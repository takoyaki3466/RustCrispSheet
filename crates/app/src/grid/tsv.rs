//! TSV の読み書きと、コピー・切り取り・貼り付けの計画。Excel と同じ引用符の規則に従う。

use std::collections::{BTreeMap, BTreeSet};

use rust_crisp_sheet_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use rust_crisp_sheet_core::{Area, Book, Cell, Content, EditError, format, merged, refs};

/// 貼り付けで書き込むセル一覧と、貼り付け後の選択範囲。
pub type PasteBatch = (Vec<(Pos, Cell)>, Area);

/// 1セル分を Excel と同じ規則で TSV へ書き出す。
fn write_tsv_field(out: &mut String, field: &str) {
    if field.contains(['\t', '\n', '\r', '"']) {
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push_str("\"\"");
            } else {
                out.push(ch);
            }
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}

/// 2次元の文字を Excel とやり取りできる TSV にする。
/// タブ・改行・引用符を含むセルは `"` で囲み、中の `"` は `""` にする。
pub fn encode_tsv(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for (r, row) in rows.iter().enumerate() {
        if r > 0 {
            out.push_str("\r\n");
        }
        for (c, field) in row.iter().enumerate() {
            if c > 0 {
                out.push('\t');
            }
            write_tsv_field(&mut out, field);
        }
    }
    out
}

/// TSV を 2次元の文字へ読む。引用符の中の改行・タブ・`""` に対応する。
pub fn parse_tsv(text: &str) -> Vec<Vec<String>> {
    if text.is_empty() {
        return Vec::new();
    }
    // Excel のコピーは末尾に改行を1つ付けるので、最後の空行として扱わない。
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .or_else(|| text.strip_suffix('\r'))
        .unwrap_or(text);

    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut in_quotes = false;
    let mut at_field_start = true;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if at_field_start => {
                    in_quotes = true;
                    at_field_start = false;
                }
                '\t' => {
                    row.push(std::mem::take(&mut field));
                    at_field_start = true;
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    at_field_start = true;
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    at_field_start = true;
                }
                _ => {
                    field.push(ch);
                    at_field_start = false;
                }
            }
        }
    }
    row.push(field);
    rows.push(row);
    rows
}

/// アプリ内でコピー・切り取りした内容。システムクリップボードの文字と一致するときに使う。
#[derive(Clone, Debug, PartialEq)]
pub struct InternalClipboard {
    pub source_doc_id: u64,
    pub source_sheet: usize,
    pub source_area: Area,
    pub rows: u32,
    pub cols: u32,
    /// `(行のずれ, 列のずれ, セル)`。空でないセルだけを疎に持つ。
    pub cells: Vec<(u32, u32, Cell)>,
    /// フィルター中のコピーで詰めたときの、元のシート行番号（空なら `source_area.first.row + dr`）。
    pub source_rows: Vec<u32>,
    /// 元の範囲に結合があるときの、結合を1つと数えた格子（N6）。
    pub grid: Option<Vec<Vec<(Pos, Cell)>>>,
    pub tsv: String,
    pub is_cut: bool,
}

impl InternalClipboard {
    /// コピー内の相対行 `dr` が元のシートの何行目だったかを返す。
    pub fn original_row(&self, dr: u32) -> u32 {
        self.source_rows.get(dr as usize).copied().unwrap_or(self.source_area.first.row + dr)
    }
}

/// 選択範囲をコピー・切り取り用に読み出す。
/// 大きさにかかわらず、全セルの配列を作らず直接 TSV（表示文字）へ書き出す。
pub fn copy_area(
    book: &Book,
    doc_id: u64,
    sheet: usize,
    area: Area,
    is_cut: bool,
) -> InternalClipboard {
    copy_area_visible(book, doc_id, sheet, area, is_cut, &BTreeSet::new())
}

/// フィルターで隠れた行を除き、見えている行だけをコピー・切り取りする。
pub fn copy_area_visible(
    book: &Book,
    doc_id: u64,
    sheet: usize,
    area: Area,
    is_cut: bool,
    hidden: &BTreeSet<u32>,
) -> InternalClipboard {
    let mut clip = copy_cells(book, doc_id, sheet, area, is_cut, hidden);
    if clip.source_rows.is_empty() && fits_grid(clip.rows, clip.cols) {
        let last = Pos::new(area.first.row + clip.rows - 1, area.first.column + clip.cols - 1);
        let copied = Area { first: area.first, last };
        if !book.merges(sheet).intersecting(copied).is_empty() {
            clip.grid = Some(merged::source_grid(book, sheet, copied));
        }
    }
    clip
}

/// 結合を1つずつ数える貼り付けをする大きさか。
fn fits_grid(rows: u32, cols: u32) -> bool {
    u64::from(rows) * u64::from(cols) <= 200_000
}

fn copy_cells(
    book: &Book,
    doc_id: u64,
    sheet: usize,
    area: Area,
    is_cut: bool,
    hidden: &BTreeSet<u32>,
) -> InternalClipboard {
    let (used_rows, used_cols) = book.size(sheet);
    let end_row = area.last.row.min(used_rows.max(area.first.row));
    let end_col = area.last.column.min(used_cols.max(area.first.column));
    let effective_cols =
        if end_col >= area.first.column { end_col - area.first.column + 1 } else { 1 };
    let empty_row_tabs = "\t".repeat((effective_cols - 1) as usize);

    // 隠れた行がなければ高速な既存経路を使う。
    if hidden.is_empty() {
        let effective_rows =
            if end_row >= area.first.row { end_row - area.first.row + 1 } else { 1 };
        let last_row = area.first.row + effective_rows - 1;
        let mut cells = Vec::new();
        let mut tsv = String::new();
        let mut next_row = area.first.row;

        let push_empty_rows = |out: &mut String, from: u32, to_exclusive: u32, first_row: u32| {
            for r in from..to_exclusive {
                if r > first_row {
                    out.push_str("\r\n");
                }
                out.push_str(&empty_row_tabs);
            }
        };

        book.visit_rows(sheet, |row, used| {
            if row < area.first.row {
                return true;
            }
            if row > last_row {
                return false;
            }
            push_empty_rows(&mut tsv, next_row, row, area.first.row);
            if row > area.first.row {
                tsv.push_str("\r\n");
            }
            let dr = row - area.first.row;
            let mut emitted_cols = 0u32;
            for entry in used {
                if entry.column < area.first.column || entry.column > end_col {
                    continue;
                }
                let dc = entry.column - area.first.column;
                if entry.cell != Cell::default() {
                    cells.push((dr, dc, entry.cell.clone()));
                }
                let value = entry
                    .result
                    .clone()
                    .unwrap_or_else(|| book.value(sheet, Pos::new(row, entry.column)));
                let shown = format::display(&value, entry.cell.format.as_deref());
                while emitted_cols < dc {
                    if emitted_cols > 0 {
                        tsv.push('\t');
                    }
                    emitted_cols += 1;
                }
                if emitted_cols > 0 {
                    tsv.push('\t');
                }
                write_tsv_field(&mut tsv, &shown);
                emitted_cols = dc + 1;
            }
            while emitted_cols < effective_cols {
                if emitted_cols > 0 {
                    tsv.push('\t');
                }
                emitted_cols += 1;
            }
            next_row = row + 1;
            true
        });

        push_empty_rows(&mut tsv, next_row, last_row + 1, area.first.row);

        return InternalClipboard {
            source_doc_id: doc_id,
            source_sheet: sheet,
            source_area: area,
            rows: effective_rows,
            cols: effective_cols,
            cells,
            source_rows: Vec::new(),
            tsv,
            is_cut,
            grid: None,
        };
    }

    // フィルター中：見えている行だけを詰めて出力する。
    let last_row = end_row.max(area.first.row);
    let mut row_entries: BTreeMap<u32, Vec<(u32, Cell, String)>> = BTreeMap::new();
    book.visit_rows(sheet, |row, used| {
        if row < area.first.row {
            return true;
        }
        if row > last_row {
            return false;
        }
        if hidden.contains(&row) {
            return true;
        }
        let mut line = Vec::new();
        for entry in used {
            if entry.column < area.first.column || entry.column > end_col {
                continue;
            }
            let dc = entry.column - area.first.column;
            let value = entry
                .result
                .clone()
                .unwrap_or_else(|| book.value(sheet, Pos::new(row, entry.column)));
            let shown = format::display(&value, entry.cell.format.as_deref());
            line.push((dc, entry.cell.clone(), shown));
        }
        if !line.is_empty() {
            row_entries.insert(row, line);
        }
        true
    });

    let mut source_rows: Vec<u32> =
        (area.first.row..=last_row).filter(|r| !hidden.contains(r)).collect();
    if source_rows.is_empty() {
        source_rows.push(area.first.row);
    }

    let mut cells = Vec::new();
    let mut tsv = String::new();
    for (dr_usize, &row) in source_rows.iter().enumerate() {
        let dr = dr_usize as u32;
        if dr > 0 {
            tsv.push_str("\r\n");
        }
        if let Some(entries) = row_entries.get(&row) {
            let mut emitted_cols = 0u32;
            for (dc, cell, shown) in entries {
                if *cell != Cell::default() {
                    cells.push((dr, *dc, cell.clone()));
                }
                while emitted_cols < *dc {
                    if emitted_cols > 0 {
                        tsv.push('\t');
                    }
                    emitted_cols += 1;
                }
                if emitted_cols > 0 {
                    tsv.push('\t');
                }
                write_tsv_field(&mut tsv, shown);
                emitted_cols = *dc + 1;
            }
            while emitted_cols < effective_cols {
                if emitted_cols > 0 {
                    tsv.push('\t');
                }
                emitted_cols += 1;
            }
        } else {
            tsv.push_str(&empty_row_tabs);
        }
    }

    InternalClipboard {
        source_doc_id: doc_id,
        source_sheet: sheet,
        source_area: area,
        rows: source_rows.len() as u32,
        cols: effective_cols,
        cells,
        source_rows,
        tsv,
        is_cut,
        grid: None,
    }
}

/// 貼り付けで書き込むセルと、貼り付け後の選択範囲を計算する。
pub fn plan_paste(
    book: &Book,
    doc_id: u64,
    sheet: usize,
    target: Area,
    clipboard_text: &str,
    internal: Option<&InternalClipboard>,
) -> Result<PasteBatch, EditError> {
    plan_paste_visible(book, doc_id, sheet, target, clipboard_text, internal, &BTreeSet::new())
}

/// フィルターで隠れた行を飛ばしながら貼り付け先を計算する。
pub fn plan_paste_visible(
    book: &Book,
    doc_id: u64,
    sheet: usize,
    target: Area,
    clipboard_text: &str,
    internal: Option<&InternalClipboard>,
    hidden: &BTreeSet<u32>,
) -> Result<PasteBatch, EditError> {
    let (writes, area) = plan_cells(book, doc_id, sheet, target, clipboard_text, internal, hidden)?;
    // 結合の左上のほかに書くと、値が隠れて見えなくなる。
    let merges = book.merges(sheet);
    if !merges.intersecting(area).is_empty()
        && writes
            .iter()
            .any(|(at, cell)| cell.content != Content::Empty && merged::origin(merges, *at) != *at)
    {
        return Err(EditError::Engine(
            "貼り付ける先の結合の形が合いません。結合を解除してから貼り付けてください".to_owned(),
        ));
    }
    Ok((writes, area))
}

fn plan_cells(
    book: &Book,
    doc_id: u64,
    sheet: usize,
    target: Area,
    clipboard_text: &str,
    internal: Option<&InternalClipboard>,
    hidden: &BTreeSet<u32>,
) -> Result<PasteBatch, EditError> {
    if let Some(clip) = internal
        && clip.tsv == clipboard_text
    {
        let move_cut = clip.is_cut && clip.source_doc_id == doc_id && clip.source_sheet == sheet;
        if !move_cut
            && hidden.is_empty()
            && fits_grid(clip.rows, clip.cols)
            && (clip.grid.is_some() || lands_on_merges(book, sheet, target, clip.rows, clip.cols))
        {
            let grid = clip.grid.clone().unwrap_or_else(|| {
                let mut found: BTreeMap<(u32, u32), Cell> =
                    clip.cells.iter().map(|(dr, dc, cell)| ((*dr, *dc), cell.clone())).collect();
                (0..clip.rows)
                    .map(|dr| {
                        (0..clip.cols)
                            .map(|dc| {
                                let column = clip.source_area.first.column + dc;
                                let cell = found.remove(&(dr, dc)).unwrap_or_default();
                                (Pos::new(clip.original_row(dr), column), cell)
                            })
                            .collect()
                    })
                    .collect()
            });
            if let Some(plan) = plan_merged_paste(book, sheet, target, &grid)? {
                return Ok(plan);
            }
        }
        return plan_internal_paste_visible(clip, target, move_cut, hidden);
    }
    let rows = parse_tsv(clipboard_text);
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0) as u32;
    if hidden.is_empty()
        && cols > 0
        && fits_grid(rows.len() as u32, cols)
        && lands_on_merges(book, sheet, target, rows.len() as u32, cols)
    {
        let home = target.first;
        let grid: Vec<Vec<_>> = rows
            .iter()
            .cloned()
            .map(|mut line| {
                line.resize(cols as usize, String::new());
                line.into_iter().map(|text| (home, Content::Text(text).into())).collect()
            })
            .collect();
        // 仮のセルはすべて同じ場所から来たことにするので、元の形は確かめずに済む。
        let plan = plan_merged_paste(book, sheet, target, &grid)?;
        let read = |(at, cell): (Pos, Cell)| match cell.content {
            Content::Text(text) => (at, book.read_input(sheet, at, &text)),
            _ => (at, cell),
        };
        if let Some((writes, area)) = plan {
            return Ok((writes.into_iter().map(read).collect(), area));
        }
    }
    plan_tsv_paste_visible(book, sheet, target, &rows, hidden)
}

/// 貼り付ける先に、結合があるか。
fn lands_on_merges(book: &Book, sheet: usize, target: Area, rows: u32, cols: u32) -> bool {
    let reach = Pos::new(
        target.first.row.saturating_add(rows - 1).max(target.last.row).min(MAX_ROWS),
        target.first.column.saturating_add(cols - 1).max(target.last.column).min(MAX_COLUMNS),
    );
    !book.merges(sheet).intersecting(Area { first: target.first, last: reach }).is_empty()
}

/// 結合したセルを1つと数えて貼り付ける（N6）。結合の左上にだけ書く。
/// 行ごとに結合の形が違い、数えると列がずれるときは `None`。
fn plan_merged_paste(
    book: &Book,
    sheet: usize,
    target: Area,
    grid: &[Vec<(Pos, Cell)>],
) -> Result<Option<PasteBatch>, EditError> {
    let first: Vec<u32> = grid.first().into_iter().flatten().map(|(at, _)| at.column).collect();
    if grid.iter().any(|line| !line.iter().map(|(at, _)| at.column).eq(first.iter().copied())) {
        return Ok(None);
    }
    // 広い範囲を選んでいるときだけ、繰り返して埋める。ちょうど割り切れないときは1回だけ貼る。
    let whole = target.last.row == MAX_ROWS || target.last.column == MAX_COLUMNS;
    let cells = if whole { Vec::new() } else { merged::cell_grid(book.merges(sheet), target) };
    let (rows, cols) = (grid.len(), grid.iter().map(Vec::len).max().unwrap_or(0));
    let tiles = rows > 0
        && cols > 0
        && cells.len() * cells.first().map_or(0, Vec::len) > 1
        && cells.len().is_multiple_of(rows)
        && cells.iter().all(|line| line.len().is_multiple_of(cols));
    let tiles = tiles.then_some(target);
    let writes = merged::plan_paste(book, sheet, grid, target.first, tiles);
    if writes.len() < grid.iter().map(Vec::len).sum() {
        return Err(EditError::OutOfRange);
    }
    let width = if tiles.is_some() { cells.first().map_or(0, Vec::len) } else { cols };
    let mut lines = writes.chunks(width.max(1)).map(|line| line.iter().map(|(at, _)| at.column));
    if let Some(first) = lines.next()
        && lines.any(|line| !line.eq(first.clone()))
    {
        return Ok(None);
    }
    let merges = book.merges(sheet);
    let area = writes.iter().map(|(at, _)| merged::span(merges, *at)).reduce(|a, b| Area {
        first: Pos::new(a.first.row.min(b.first.row), a.first.column.min(b.first.column)),
        last: Pos::new(a.last.row.max(b.last.row), a.last.column.max(b.last.column)),
    });
    Ok(Some((writes, area.unwrap_or(target))))
}

/// `start_row` から始めて隠れた行を飛ばし、`count` 本の可視行番号を集める。
fn collect_target_rows(
    start_row: u32,
    count: u32,
    hidden: &BTreeSet<u32>,
) -> Result<Vec<u32>, EditError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if hidden.is_empty() {
        let last = start_row.checked_add(count - 1).ok_or(EditError::OutOfRange)?;
        if last > MAX_ROWS {
            return Err(EditError::OutOfRange);
        }
        return Ok((start_row..=last).collect());
    }
    let mut rows = Vec::with_capacity(count as usize);
    let mut cur = start_row;
    for _ in 0..count {
        while cur <= MAX_ROWS && hidden.contains(&cur) {
            cur += 1;
        }
        if cur > MAX_ROWS {
            return Err(EditError::OutOfRange);
        }
        rows.push(cur);
        cur = cur.saturating_add(1);
    }
    Ok(rows)
}

/// 選択範囲 `target` 内の見えている行数と列数から繰り返し回数を求める。
fn tile_counts_visible(
    src_rows: u32,
    src_cols: u32,
    target: Area,
    hidden: &BTreeSet<u32>,
) -> (u32, u32) {
    let sel_rows = if hidden.is_empty() {
        target.last.row - target.first.row + 1
    } else {
        let hidden_in = hidden.range(target.first.row..=target.last.row).count() as u32;
        (target.last.row - target.first.row + 1).saturating_sub(hidden_in)
    };
    let sel_cols = target.last.column - target.first.column + 1;
    if sel_rows > 0
        && sel_rows.is_multiple_of(src_rows)
        && sel_cols.is_multiple_of(src_cols)
        && (sel_rows > 1 || sel_cols > 1)
    {
        (sel_rows / src_rows, sel_cols / src_cols)
    } else {
        (1, 1)
    }
}

/// アプリ内コピー・切り取りの貼り付け。
pub fn plan_internal_paste(
    clip: &InternalClipboard,
    target: Area,
    move_cut: bool,
) -> Result<PasteBatch, EditError> {
    plan_internal_paste_visible(clip, target, move_cut, &BTreeSet::new())
}

/// 隠れた行を飛ばすアプリ内貼り付け。
pub fn plan_internal_paste_visible(
    clip: &InternalClipboard,
    target: Area,
    move_cut: bool,
    hidden: &BTreeSet<u32>,
) -> Result<PasteBatch, EditError> {
    let (tile_rows, tile_cols) =
        if move_cut { (1, 1) } else { tile_counts_visible(clip.rows, clip.cols, target, hidden) };
    let total_rows = clip.rows.checked_mul(tile_rows).ok_or(EditError::OutOfRange)?;
    let total_cols = clip.cols.checked_mul(tile_cols).ok_or(EditError::OutOfRange)?;
    let target_rows = collect_target_rows(target.first.row, total_rows, hidden)?;
    let last_col = target.first.column.checked_add(total_cols - 1).ok_or(EditError::OutOfRange)?;
    if last_col > MAX_COLUMNS {
        return Err(EditError::OutOfRange);
    }

    let mut map: BTreeMap<(u32, u32), &Cell> = BTreeMap::new();
    for (dr, dc, cell) in &clip.cells {
        map.insert((*dr, *dc), cell);
    }

    let mut writes = Vec::new();
    for tr in 0..tile_rows {
        for tc in 0..tile_cols {
            let base_col = target.first.column + tc * clip.cols;
            for dr in 0..clip.rows {
                let dst_row = target_rows[(tr * clip.rows + dr) as usize];
                for dc in 0..clip.cols {
                    let dst = Pos::new(dst_row, base_col + dc);
                    let cell = match map.get(&(dr, dc)) {
                        Some(src_cell) if move_cut => (*src_cell).clone(),
                        Some(src_cell) => {
                            let from =
                                Pos::new(clip.original_row(dr), clip.source_area.first.column + dc);
                            translate_cell(src_cell, from, dst)
                        }
                        None => Cell::default(),
                    };
                    writes.push((dst, cell));
                }
            }
        }
    }
    let first_row = target_rows.first().copied().unwrap_or(target.first.row);
    let last_row = target_rows.last().copied().unwrap_or(first_row);
    let pasted_area = Area {
        first: Pos::new(first_row, target.first.column),
        last: Pos::new(last_row, last_col),
    };
    Ok((writes, pasted_area))
}

/// 外部 TSV の貼り付け。
pub fn plan_tsv_paste(
    book: &Book,
    sheet: usize,
    target: Area,
    rows: &[Vec<String>],
) -> Result<PasteBatch, EditError> {
    plan_tsv_paste_visible(book, sheet, target, rows, &BTreeSet::new())
}

/// 隠れた行を飛ばす外部 TSV の貼り付け。
pub fn plan_tsv_paste_visible(
    book: &Book,
    sheet: usize,
    target: Area,
    rows: &[Vec<String>],
    hidden: &BTreeSet<u32>,
) -> Result<PasteBatch, EditError> {
    if rows.is_empty() {
        return Ok((Vec::new(), target));
    }
    let src_rows = rows.len() as u32;
    let src_cols = rows.iter().map(Vec::len).max().unwrap_or(0) as u32;
    if src_cols == 0 {
        return Ok((Vec::new(), target));
    }
    let (tile_rows, tile_cols) = tile_counts_visible(src_rows, src_cols, target, hidden);
    let total_rows = src_rows.checked_mul(tile_rows).ok_or(EditError::OutOfRange)?;
    let total_cols = src_cols.checked_mul(tile_cols).ok_or(EditError::OutOfRange)?;
    let target_rows = collect_target_rows(target.first.row, total_rows, hidden)?;
    let last_col = target.first.column.checked_add(total_cols - 1).ok_or(EditError::OutOfRange)?;
    if last_col > MAX_COLUMNS {
        return Err(EditError::OutOfRange);
    }

    let mut writes = Vec::with_capacity((total_rows as usize) * (total_cols as usize));
    for tr in 0..tile_rows {
        for tc in 0..tile_cols {
            let base_col = target.first.column + tc * src_cols;
            for (dr, line) in rows.iter().enumerate() {
                let dst_row = target_rows[(tr * src_rows + dr as u32) as usize];
                for dc in 0..src_cols as usize {
                    let text = line.get(dc).map_or("", String::as_str);
                    let dst = Pos::new(dst_row, base_col + dc as u32);
                    writes.push((dst, book.read_input(sheet, dst, text)));
                }
            }
        }
    }
    let first_row = target_rows.first().copied().unwrap_or(target.first.row);
    let last_row = target_rows.last().copied().unwrap_or(first_row);
    let pasted_area = Area {
        first: Pos::new(first_row, target.first.column),
        last: Pos::new(last_row, last_col),
    };
    Ok((writes, pasted_area))
}

fn translate_cell(cell: &Cell, from: Pos, to: Pos) -> Cell {
    let content = match &cell.content {
        Content::Formula(text) => Content::Formula(refs::translate(text, from, to)),
        other => other.clone(),
    };
    Cell { content, format: cell.format.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_crisp_sheet_core::Value;

    #[test]
    fn tsv_round_trip_with_tabs_newlines_and_quotes() {
        let data = vec![
            vec!["plain".into(), "with\ttab".into(), "a\"b".into()],
            vec!["line1\nline2".into(), "win\r\nline".into(), "".into()],
            vec!["\"quoted\"".into(), "日本語".into(), "007".into()],
        ];
        let encoded = encode_tsv(&data);
        assert_eq!(parse_tsv(&encoded), data);
        assert_eq!(parse_tsv(&format!("{encoded}\r\n")), data);
        assert!(parse_tsv("").is_empty());
    }

    #[test]
    fn internal_paste_translates_formulas_and_tiles() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        book.type_text(0, Pos::new(2, 1), "20").unwrap();
        book.type_text(0, Pos::new(1, 2), "=A1*2").unwrap();

        let clip = copy_area(&book, 1, 0, Area::cell(Pos::new(1, 2)), false);
        let target = Area { first: Pos::new(1, 2), last: Pos::new(2, 2) };
        let (writes, area) = plan_paste(&book, 1, 0, target, &clip.tsv, Some(&clip)).unwrap();
        assert_eq!(area, target);
        book.set_cells(0, "貼り付け", writes).unwrap();
        assert_eq!(book.formula(0, Pos::new(2, 2)).as_deref(), Some("=A2*2"));
        assert_eq!(book.value(0, Pos::new(2, 2)), Value::Number(40.));
    }

    #[test]
    fn cut_paste_preserves_relative_and_fixed_formulas_without_tiling() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        book.type_text(0, Pos::new(2, 2), "5").unwrap();
        book.type_text(0, Pos::new(1, 3), "=A1+$B$2").unwrap();

        let clip = copy_area(&book, 1, 0, Area::cell(Pos::new(1, 3)), true);
        // 倍数の範囲（3x2）を選んでいても、切り取りは繰り返さず1回だけ貼る。
        let multi_target = Area { first: Pos::new(4, 4), last: Pos::new(6, 5) };
        let (writes, area) = plan_paste(&book, 1, 0, multi_target, &clip.tsv, Some(&clip)).unwrap();
        assert_eq!(area, Area::cell(Pos::new(4, 4)));
        assert_eq!(writes.len(), 1);
        book.set_cells(0, "貼り付け", writes).unwrap();
        assert_eq!(book.formula(0, Pos::new(4, 4)).as_deref(), Some("=A1+$B$2"));
        assert_eq!(book.value(0, Pos::new(4, 4)), Value::Number(15.));
    }

    #[test]
    fn copy_area_over_200k_cells_produces_valid_tsv_with_display_values() {
        let mut book = Book::new();
        // 50,001 行 × 5 列 = 250,005 セル（200,000 セル超・疎なので高速）。
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        book.type_text(0, Pos::new(1, 3), "=A1*3").unwrap();
        book.type_text(0, Pos::new(50_001, 5), "最後").unwrap();

        let area = Area { first: Pos::new(1, 1), last: Pos::new(50_001, 5) };
        let clip = copy_area(&book, 1, 0, area, false);
        let parsed = parse_tsv(&clip.tsv);
        assert_eq!(parsed.len(), 50_001);
        assert_eq!(parsed[0], vec!["10", "", "30", "", ""]);
        assert_eq!(parsed[1], vec!["", "", "", "", ""]);
        assert_eq!(parsed[50_000], vec!["", "", "", "", "最後"]);
    }

    #[test]
    fn paste_past_sheet_edge_returns_out_of_range() {
        let book = Book::new();
        let rows = vec![vec!["a".into(), "b".into()]];
        let target = Area::cell(Pos::new(1, MAX_COLUMNS));
        assert_eq!(plan_tsv_paste(&book, 0, target, &rows), Err(EditError::OutOfRange));
    }

    #[test]
    fn a_merge_counts_as_one_cell_when_pasting() {
        let area = |text: &str| Area::parse(text).unwrap();
        let mut book = Book::new();
        for (at, text) in [("A1", "1"), ("B1", "=A1*2"), ("A3", "2"), ("B3", "=A3*2")] {
            book.type_text(0, area(at).first, text).unwrap();
        }
        for merge in ["A1:A2", "B1:B2", "A3:A4", "B3:B4", "D1:D3", "D4:D6"] {
            book.merge_cells(0, area(merge)).unwrap();
        }
        let shown = |writes: &[(Pos, Cell)]| -> Vec<String> {
            writes.iter().map(|(at, cell)| format!("{at}={:?}", cell.content)).collect()
        };
        // 2行の結合から、3行の結合と、結合のない所へ。
        let clip = copy_area(&book, 1, 0, area("B1:B4"), false);
        let paste = |target: &str, clip: &InternalClipboard| {
            plan_paste(&book, 1, 0, area(target), &clip.tsv, Some(clip)).unwrap()
        };
        let (writes, pasted) = paste("D1:D3", &clip);
        assert_eq!(shown(&writes), ["D1=Formula(\"=C1*2\")", "D4=Formula(\"=C4*2\")"]);
        assert_eq!(pasted, area("D1:D6"));
        let (writes, _) = paste("F1", &clip);
        assert_eq!(shown(&writes), ["F1=Formula(\"=E1*2\")", "F2=Formula(\"=E2*2\")"]);

        // 1つのセルを、選んだ結合のすべてへ。
        let clip = copy_area(&book, 1, 0, area("A1:A2"), false);
        assert_eq!(shown(&paste("D1:D6", &clip).0), ["D1=Number(1.0)", "D4=Number(1.0)"]);

        // ほかのアプリの文字。
        let (writes, _) = plan_paste(&book, 1, 0, area("D1:D3"), "x\r\n5", None).unwrap();
        assert_eq!(shown(&writes), ["D1=Text(\"x\")", "D4=Number(5.0)"]);
    }

    #[test]
    fn uneven_merges_keep_their_columns() {
        let area = |text: &str| Area::parse(text).unwrap();
        let mut book = Book::new();
        for (at, text) in [("A1", "1"), ("B1", "2"), ("B2", "3")] {
            book.type_text(0, area(at).first, text).unwrap();
        }
        book.merge_cells(0, area("A1:A2")).unwrap();
        book.merge_cells(0, area("H1:H2")).unwrap();
        let clip = copy_area(&book, 1, 0, area("A1:B2"), false);
        let paste = |book: &Book, target: &str| {
            plan_paste(book, 1, 0, area(target), &clip.tsv, Some(&clip)).map(|(writes, _)| {
                let filled = writes.iter().filter(|(_, cell)| cell.content != Content::Empty);
                filled.map(|(at, cell)| format!("{at}={:?}", cell.content)).collect::<Vec<_>>()
            })
        };
        for (target, [a, b, c]) in [("D1", ["D1", "E1", "E2"]), ("H1:H2", ["H1", "I1", "I2"])] {
            let wanted = [
                format!("{a}=Number(1.0)"),
                format!("{b}=Number(2.0)"),
                format!("{c}=Number(3.0)"),
            ];
            assert_eq!(paste(&book, target).unwrap(), wanted);
        }
        // 値が結合に隠れるときは、断る。
        assert!(plan_paste(&book, 1, 0, area("H1"), "1\t2\r\n3\t4", None).is_err());
    }
}
