//! TSV の読み書きと、コピー・切り取り・貼り付けの計画。Excel と同じ引用符の規則に従う。

use table_editor_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use table_editor_core::{Area, Book, Cell, Content, EditError, format, refs};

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
    pub tsv: String,
    pub is_cut: bool,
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
    let (used_rows, used_cols) = book.size(sheet);
    let end_row = area.last.row.min(used_rows.max(area.first.row));
    let end_col = area.last.column.min(used_cols.max(area.first.column));
    // 選んだ範囲が使っている範囲の外なら、1セル分だけ空のまま扱う。
    let effective_rows = if end_row >= area.first.row { end_row - area.first.row + 1 } else { 1 };
    let effective_cols =
        if end_col >= area.first.column { end_col - area.first.column + 1 } else { 1 };
    let last_row = area.first.row + effective_rows - 1;

    let mut cells = Vec::new();
    let mut tsv = String::new();
    let empty_row_tabs = "\t".repeat((effective_cols - 1) as usize);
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

    InternalClipboard {
        source_doc_id: doc_id,
        source_sheet: sheet,
        source_area: area,
        rows: effective_rows,
        cols: effective_cols,
        cells,
        tsv,
        is_cut,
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
    if let Some(clip) = internal
        && clip.tsv == clipboard_text
    {
        let move_cut = clip.is_cut && clip.source_doc_id == doc_id && clip.source_sheet == sheet;
        return plan_internal_paste(clip, target, move_cut);
    }
    let rows = parse_tsv(clipboard_text);
    plan_tsv_paste(book, sheet, target, &rows)
}

/// アプリ内コピー・切り取りの貼り付け。
/// `move_cut`（同一シートの切り取り移動）では数式の参照をずらさず、1回だけ貼る。
/// コピーでは数式の相対参照を `refs::translate` でずらし、倍数選択なら繰り返す。
pub fn plan_internal_paste(
    clip: &InternalClipboard,
    target: Area,
    move_cut: bool,
) -> Result<PasteBatch, EditError> {
    let (tile_rows, tile_cols) =
        if move_cut { (1, 1) } else { tile_counts(clip.rows, clip.cols, target) };
    let total_rows = clip.rows.checked_mul(tile_rows).ok_or(EditError::OutOfRange)?;
    let total_cols = clip.cols.checked_mul(tile_cols).ok_or(EditError::OutOfRange)?;
    let last_row = target.first.row.checked_add(total_rows - 1).ok_or(EditError::OutOfRange)?;
    let last_col = target.first.column.checked_add(total_cols - 1).ok_or(EditError::OutOfRange)?;
    if last_row > MAX_ROWS || last_col > MAX_COLUMNS {
        return Err(EditError::OutOfRange);
    }

    let mut map: std::collections::BTreeMap<(u32, u32), &Cell> = std::collections::BTreeMap::new();
    for (dr, dc, cell) in &clip.cells {
        map.insert((*dr, *dc), cell);
    }

    let mut writes = Vec::new();
    for tr in 0..tile_rows {
        for tc in 0..tile_cols {
            let base_row = target.first.row + tr * clip.rows;
            let base_col = target.first.column + tc * clip.cols;
            for dr in 0..clip.rows {
                for dc in 0..clip.cols {
                    let dst = Pos::new(base_row + dr, base_col + dc);
                    let cell = match map.get(&(dr, dc)) {
                        Some(src_cell) if move_cut => (*src_cell).clone(),
                        Some(src_cell) => {
                            let from = Pos::new(
                                clip.source_area.first.row + dr,
                                clip.source_area.first.column + dc,
                            );
                            translate_cell(src_cell, from, dst)
                        }
                        None => Cell::default(),
                    };
                    writes.push((dst, cell));
                }
            }
        }
    }
    let pasted_area = Area { first: target.first, last: Pos::new(last_row, last_col) };
    Ok((writes, pasted_area))
}

/// 外部 TSV の貼り付け。
pub fn plan_tsv_paste(
    book: &Book,
    sheet: usize,
    target: Area,
    rows: &[Vec<String>],
) -> Result<PasteBatch, EditError> {
    if rows.is_empty() {
        return Ok((Vec::new(), target));
    }
    let src_rows = rows.len() as u32;
    let src_cols = rows.iter().map(Vec::len).max().unwrap_or(0) as u32;
    if src_cols == 0 {
        return Ok((Vec::new(), target));
    }
    let (tile_rows, tile_cols) = tile_counts(src_rows, src_cols, target);
    let total_rows = src_rows.checked_mul(tile_rows).ok_or(EditError::OutOfRange)?;
    let total_cols = src_cols.checked_mul(tile_cols).ok_or(EditError::OutOfRange)?;
    let last_row = target.first.row.checked_add(total_rows - 1).ok_or(EditError::OutOfRange)?;
    let last_col = target.first.column.checked_add(total_cols - 1).ok_or(EditError::OutOfRange)?;
    if last_row > MAX_ROWS || last_col > MAX_COLUMNS {
        return Err(EditError::OutOfRange);
    }

    let mut writes = Vec::with_capacity((total_rows as usize) * (total_cols as usize));
    for tr in 0..tile_rows {
        for tc in 0..tile_cols {
            let base_row = target.first.row + tr * src_rows;
            let base_col = target.first.column + tc * src_cols;
            for (dr, line) in rows.iter().enumerate() {
                for dc in 0..src_cols as usize {
                    let text = line.get(dc).map_or("", String::as_str);
                    let dst = Pos::new(base_row + dr as u32, base_col + dc as u32);
                    writes.push((dst, book.read_input(sheet, dst, text)));
                }
            }
        }
    }
    let pasted_area = Area { first: target.first, last: Pos::new(last_row, last_col) };
    Ok((writes, pasted_area))
}

fn tile_counts(src_rows: u32, src_cols: u32, target: Area) -> (u32, u32) {
    let sel_rows = target.last.row - target.first.row + 1;
    let sel_cols = target.last.column - target.first.column + 1;
    if sel_rows.is_multiple_of(src_rows)
        && sel_cols.is_multiple_of(src_cols)
        && (sel_rows > 1 || sel_cols > 1)
    {
        (sel_rows / src_rows, sel_cols / src_cols)
    } else {
        (1, 1)
    }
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
    use table_editor_core::Value;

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
}
