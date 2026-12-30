//! フィル（Ctrl+D・Ctrl+R・選択の右下のつまみのドラッグ）。
//! 値の繰り返し、数式の相対参照のずらし、数値の等差を扱う。

use std::collections::BTreeSet;

use rust_crisp_sheet_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use rust_crisp_sheet_core::{Area, Book, Cell, Content, merged, refs};

/// Ctrl+D（下方向へコピー）。1行だけ選んだときは1つ上の行を写す。
pub fn plan_fill_down(book: &Book, sheet: usize, area: Area) -> Vec<(Pos, Cell)> {
    plan_fill_down_visible(book, sheet, area, &BTreeSet::new())
}

/// フィルターで隠れた行をスキップする Ctrl+D。
pub fn plan_fill_down_visible(
    book: &Book,
    sheet: usize,
    area: Area,
    hidden: &BTreeSet<u32>,
) -> Vec<(Pos, Cell)> {
    if !book.merges(sheet).is_empty() {
        return plan_fill_down_merged(book, sheet, area, hidden);
    }
    let (src_row, dst_rows): (u32, Vec<u32>) = if area.first.row == area.last.row {
        if area.first.row <= 1 || hidden.contains(&area.first.row) {
            return Vec::new();
        }
        let mut above = area.first.row - 1;
        while above >= 1 && hidden.contains(&above) {
            if above == 1 {
                return Vec::new();
            }
            above -= 1;
        }
        if hidden.contains(&above) {
            return Vec::new();
        }
        (above, vec![area.first.row])
    } else {
        let mut first_vis = None;
        let mut r = area.first.row;
        while r <= area.last.row {
            if !hidden.contains(&r) {
                first_vis = Some(r);
                break;
            }
            if r == MAX_ROWS {
                break;
            }
            r += 1;
        }
        let Some(src) = first_vis else { return Vec::new() };
        let (used_rows, _) = book.size(sheet);
        let end_row = if area.last.row == MAX_ROWS { used_rows.max(src) } else { area.last.row };
        let dsts: Vec<u32> =
            ((src + 1)..=end_row.min(MAX_ROWS)).filter(|row| !hidden.contains(row)).collect();
        (src, dsts)
    };
    if dst_rows.is_empty() {
        return Vec::new();
    }
    // 全列選択などのとき、使っている列を超えて空セルを大量に作らない。
    let (_, used_cols) = book.size(sheet);
    let max_col = if area.last.column == MAX_COLUMNS && area.first.column == 1 {
        used_cols.max(1)
    } else {
        area.last.column
    };
    let mut writes = Vec::new();
    for col in area.first.column..=max_col {
        let src_pos = Pos::new(src_row, col);
        let src_cell = book.cell(sheet, src_pos);
        if src_cell == Cell::default() && area.last.row == MAX_ROWS {
            continue;
        }
        for &row in &dst_rows {
            let dst = Pos::new(row, col);
            writes.push((dst, copy_cell_to(&src_cell, src_pos, dst)));
        }
    }
    writes
}

/// Ctrl+R（右方向へコピー）。1列だけ選んだときは1つ左の列を写す。
pub fn plan_fill_right(book: &Book, sheet: usize, area: Area) -> Vec<(Pos, Cell)> {
    plan_fill_right_visible(book, sheet, area, &BTreeSet::new())
}

/// フィルターで隠れた行をスキップする Ctrl+R。
pub fn plan_fill_right_visible(
    book: &Book,
    sheet: usize,
    area: Area,
    hidden: &BTreeSet<u32>,
) -> Vec<(Pos, Cell)> {
    if !book.merges(sheet).is_empty() {
        return plan_fill_right_merged(book, sheet, area, hidden);
    }
    let (src_col, dst_start, dst_end) = if area.first.column == area.last.column {
        if area.first.column <= 1 {
            return Vec::new();
        }
        (area.first.column - 1, area.first.column, area.first.column)
    } else {
        (area.first.column, area.first.column + 1, area.last.column)
    };
    let (used_rows, _) = book.size(sheet);
    let max_row = if area.last.row == MAX_ROWS && area.first.row == 1 {
        used_rows.max(1)
    } else {
        area.last.row
    };
    let mut writes = Vec::new();
    for row in area.first.row..=max_row {
        if hidden.contains(&row) {
            continue;
        }
        let src_pos = Pos::new(row, src_col);
        let src_cell = book.cell(sheet, src_pos);
        if src_cell == Cell::default() && area.last.column == MAX_COLUMNS {
            continue;
        }
        let end_col = dst_end.min(MAX_COLUMNS);
        for col in dst_start..=end_col {
            let dst = Pos::new(row, col);
            writes.push((dst, copy_cell_to(&src_cell, src_pos, dst)));
        }
    }
    writes
}

/// つまみのドラッグ先から、フィルする範囲を決める。縦か横の伸びが大きい側だけ伸ばす。
pub fn autofill_target(source: Area, hover: Pos) -> Area {
    let down = hover.row.saturating_sub(source.last.row);
    let up = source.first.row.saturating_sub(hover.row);
    let right = hover.column.saturating_sub(source.last.column);
    let left = source.first.column.saturating_sub(hover.column);
    let vert = down.max(up);
    let horiz = right.max(left);
    if vert == 0 && horiz == 0 {
        return source;
    }
    if vert >= horiz {
        if down >= up {
            Area {
                first: source.first,
                last: Pos::new(hover.row.max(source.last.row), source.last.column),
            }
        } else {
            Area {
                first: Pos::new(hover.row.min(source.first.row), source.first.column),
                last: source.last,
            }
        }
    } else if right >= left {
        Area {
            first: source.first,
            last: Pos::new(source.last.row, hover.column.max(source.last.column)),
        }
    } else {
        Area {
            first: Pos::new(source.first.row, hover.column.min(source.first.column)),
            last: source.last,
        }
    }
}

/// オートフィル。元の範囲 `source` から広げた `target` の増えた部分を埋める。
pub fn plan_autofill(book: &Book, sheet: usize, source: Area, target: Area) -> Vec<(Pos, Cell)> {
    plan_autofill_visible(book, sheet, source, target, &BTreeSet::new())
}

/// フィルターで隠れた行をスキップするオートフィル。
pub fn plan_autofill_visible(
    book: &Book,
    sheet: usize,
    source: Area,
    target: Area,
    hidden: &BTreeSet<u32>,
) -> Vec<(Pos, Cell)> {
    if source == target {
        return Vec::new();
    }
    let merges = book.merges(sheet);
    if !merges.is_empty() && !merges.intersecting(target).is_empty() {
        return plan_autofill_merged(book, sheet, source, target, hidden);
    }
    let mut writes = Vec::new();
    if target.last.row > source.last.row || target.first.row < source.first.row {
        // 縦方向。見えている行だけをサンプル・書き込み先にする。
        let src_rows: Vec<u32> =
            (source.first.row..=source.last.row).filter(|r| !hidden.contains(r)).collect();
        if src_rows.is_empty() {
            return Vec::new();
        }
        let down_rows: Vec<u32> =
            ((source.last.row + 1)..=target.last.row).filter(|r| !hidden.contains(r)).collect();
        let up_rows: Vec<u32> =
            (target.first.row..source.first.row).filter(|r| !hidden.contains(r)).collect();
        let len = src_rows.len() as i64;
        for col in source.first.column..=source.last.column {
            let samples: Vec<(Pos, Cell)> = src_rows
                .iter()
                .map(|&row| {
                    let pos = Pos::new(row, col);
                    (pos, book.cell(sheet, pos))
                })
                .collect();
            let trend = numeric_trend(&samples);
            for (idx, &row) in down_rows.iter().enumerate() {
                let offset = len + idx as i64;
                let dst = Pos::new(row, col);
                writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
            }
            let up_len = up_rows.len() as i64;
            for (idx, &row) in up_rows.iter().enumerate() {
                let offset = idx as i64 - up_len;
                let dst = Pos::new(row, col);
                writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
            }
        }
    } else if target.last.column > source.last.column || target.first.column < source.first.column {
        // 横方向。見えている行だけを対象にする。
        for row in source.first.row..=source.last.row {
            if hidden.contains(&row) {
                continue;
            }
            let samples: Vec<(Pos, Cell)> = (source.first.column..=source.last.column)
                .map(|col| {
                    let pos = Pos::new(row, col);
                    (pos, book.cell(sheet, pos))
                })
                .collect();
            let trend = numeric_trend(&samples);
            let len = samples.len() as i64;
            for col in (source.last.column + 1)..=target.last.column {
                let offset = i64::from(col - source.first.column);
                let dst = Pos::new(row, col);
                writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
            }
            for col in target.first.column..source.first.column {
                let offset = i64::from(col) - i64::from(source.first.column);
                let dst = Pos::new(row, col);
                writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
            }
        }
    }
    writes
}

/// 2個以上の有限な数値が並んでいるとき、直線（等差）の切片と傾きを返す。
fn numeric_trend(samples: &[(Pos, Cell)]) -> Option<(f64, f64)> {
    if samples.len() < 2 {
        return None;
    }
    let mut values = Vec::with_capacity(samples.len());
    for (_, cell) in samples {
        match cell.content {
            Content::Number(v) if v.is_finite() => values.push(v),
            _ => return None,
        }
    }
    let n = values.len() as f64;
    let sum_x = n * (n - 1.) / 2.;
    let sum_xx = (n - 1.) * n * (2. * n - 1.) / 6.;
    let sum_y: f64 = values.iter().sum();
    let sum_xy: f64 = values.iter().enumerate().map(|(i, &y)| (i as f64) * y).sum();
    let denom = n * sum_xx - sum_x * sum_x;
    if denom.abs() < f64::EPSILON {
        return None;
    }
    let slope = (n * sum_xy - sum_x * sum_y) / denom;
    let intercept = (sum_y - slope * sum_x) / n;
    (intercept.is_finite() && slope.is_finite()).then_some((intercept, slope))
}

fn fill_step(
    samples: &[(Pos, Cell)],
    trend: Option<(f64, f64)>,
    offset: i64,
    len: i64,
    dst: Pos,
) -> Cell {
    let index = offset.rem_euclid(len) as usize;
    let (src_pos, src_cell) = &samples[index];
    if let Some((intercept, slope)) = trend {
        let mut value = intercept + slope * (offset as f64);
        if !value.is_finite() {
            return copy_cell_to(src_cell, *src_pos, dst);
        }
        // 小数の誤差で 0 が -0.0 や 1e-15 にならないように整える。
        if value == 0. || (value.abs() < 1e-12 && intercept.fract() == 0. && slope.fract() == 0.) {
            value = 0.;
        }
        return Cell { content: Content::Number(value), format: src_cell.format.clone() };
    }
    copy_cell_to(src_cell, *src_pos, dst)
}

fn copy_cell_to(src: &Cell, from: Pos, to: Pos) -> Cell {
    let content = match &src.content {
        Content::Formula(text) => Content::Formula(refs::translate(text, from, to)),
        other => other.clone(),
    };
    Cell { content, format: src.format.clone() }
}

/// 結合セルを1つのセルとして数える Ctrl+D。結合の左上にだけ書く。
fn plan_fill_down_merged(
    book: &Book,
    sheet: usize,
    area: Area,
    hidden: &BTreeSet<u32>,
) -> Vec<(Pos, Cell)> {
    let merges = book.merges(sheet);
    let (used_rows, used_cols) = book.size(sheet);
    let max_merge_row = merges.all().iter().map(|m| m.last.row).max().unwrap_or(0);
    let max_merge_col = merges.all().iter().map(|m| m.last.column).max().unwrap_or(0);
    let end_row = if area.last.row == MAX_ROWS {
        used_rows.max(max_merge_row).max(area.first.row)
    } else {
        area.last.row
    };
    let end_col = if area.last.column == MAX_COLUMNS && area.first.column == 1 {
        used_cols.max(max_merge_col).max(1)
    } else {
        area.last.column
    };
    let effective =
        Area { first: area.first, last: Pos::new(end_row.min(MAX_ROWS), end_col.min(MAX_COLUMNS)) };
    let grid = merged::cell_grid_visible(merges, effective, hidden);
    if grid.is_empty() {
        return Vec::new();
    }

    let mut writes = Vec::new();
    if grid.len() == 1 {
        for &dst in &grid[0] {
            let sp = merged::span(merges, dst);
            if sp.first.row <= 1 {
                continue;
            }
            let Some(above) = (1..sp.first.row).rev().find(|r| !hidden.contains(r)) else {
                continue;
            };
            let src_pos = merged::origin(merges, Pos::new(above, sp.first.column));
            let src_cell = book.cell(sheet, src_pos);
            writes.push((dst, copy_cell_to(&src_cell, src_pos, dst)));
        }
        return writes;
    }

    let sources: Vec<(Pos, Area, Cell)> = grid[0]
        .iter()
        .map(|&pos| (pos, merged::span(merges, pos), book.cell(sheet, pos)))
        .collect();
    let uniform_width = grid.iter().all(|row| row.len() == sources.len());
    for row_cells in &grid[1..] {
        for (c, &dst) in row_cells.iter().enumerate() {
            let chosen = if uniform_width {
                sources.get(c)
            } else {
                sources
                    .iter()
                    .find(|(_, sp, _)| (sp.first.column..=sp.last.column).contains(&dst.column))
                    .or_else(|| sources.get(c % sources.len()))
            };
            let Some((src_pos, _, src_cell)) = chosen else {
                continue;
            };
            if *src_cell == Cell::default() && area.last.row == MAX_ROWS {
                continue;
            }
            writes.push((dst, copy_cell_to(src_cell, *src_pos, dst)));
        }
    }
    writes
}

/// 結合セルを1つのセルとして数える Ctrl+R。結合の左上にだけ書く。
fn plan_fill_right_merged(
    book: &Book,
    sheet: usize,
    area: Area,
    hidden: &BTreeSet<u32>,
) -> Vec<(Pos, Cell)> {
    let merges = book.merges(sheet);
    let (used_rows, used_cols) = book.size(sheet);
    let max_merge_row = merges.all().iter().map(|m| m.last.row).max().unwrap_or(0);
    let max_merge_col = merges.all().iter().map(|m| m.last.column).max().unwrap_or(0);
    let end_row = if area.last.row == MAX_ROWS && area.first.row == 1 {
        used_rows.max(max_merge_row).max(1)
    } else {
        area.last.row
    };
    let end_col = if area.last.column == MAX_COLUMNS {
        used_cols.max(max_merge_col).max(area.first.column)
    } else {
        area.last.column
    };
    let effective =
        Area { first: area.first, last: Pos::new(end_row.min(MAX_ROWS), end_col.min(MAX_COLUMNS)) };
    let grid = merged::cell_grid_visible(merges, effective, hidden);
    if grid.is_empty() {
        return Vec::new();
    }

    let single_col = grid.iter().all(|row| {
        row.len() == 1 && merged::span(merges, row[0]).last.column >= effective.last.column
    });
    let mut writes = Vec::new();
    if single_col {
        for row_cells in &grid {
            let dst = row_cells[0];
            let sp = merged::span(merges, dst);
            if sp.first.column <= 1 {
                continue;
            }
            let src_pos = merged::origin(merges, Pos::new(sp.first.row, sp.first.column - 1));
            let src_cell = book.cell(sheet, src_pos);
            writes.push((dst, copy_cell_to(&src_cell, src_pos, dst)));
        }
        return writes;
    }

    for row_cells in &grid {
        let first = row_cells[0];
        let first_span = merged::span(merges, first);
        if first_span.first.column <= effective.first.column {
            let src_cell = book.cell(sheet, first);
            if src_cell == Cell::default() && area.last.column == MAX_COLUMNS {
                continue;
            }
            for &dst in &row_cells[1..] {
                writes.push((dst, copy_cell_to(&src_cell, first, dst)));
            }
        } else {
            // 左端が上の行からの縦結合で覆われている行は、その縦結合の左上から写す。
            let src_pos = merged::origin(merges, Pos::new(first.row, effective.first.column));
            let src_cell = book.cell(sheet, src_pos);
            if src_cell == Cell::default() && area.last.column == MAX_COLUMNS {
                continue;
            }
            for &dst in row_cells {
                writes.push((dst, copy_cell_to(&src_cell, src_pos, dst)));
            }
        }
    }
    writes
}

/// 結合セルを1つのセルとして数えるオートフィル。連番も結合を1つと数えて進める。
fn plan_autofill_merged(
    book: &Book,
    sheet: usize,
    source: Area,
    target: Area,
    hidden: &BTreeSet<u32>,
) -> Vec<(Pos, Cell)> {
    let merges = book.merges(sheet);
    let src_grid = merged::cell_grid_visible(merges, source, hidden);
    if src_grid.is_empty() {
        return Vec::new();
    }
    let src_seen: BTreeSet<Pos> = src_grid.iter().flatten().copied().collect();
    let mut writes = Vec::new();

    if target.last.row > source.last.row || target.first.row < source.first.row {
        let down_grid = if target.last.row > source.last.row {
            let area = Area {
                first: Pos::new(source.last.row + 1, source.first.column),
                last: Pos::new(target.last.row, source.last.column),
            };
            filter_grid(merged::cell_grid_visible(merges, area, hidden), &src_seen)
        } else {
            Vec::new()
        };
        let up_grid = if target.first.row < source.first.row {
            let area = Area {
                first: Pos::new(target.first.row, source.first.column),
                last: Pos::new(source.first.row - 1, source.last.column),
            };
            filter_grid(merged::cell_grid_visible(merges, area, hidden), &src_seen)
        } else {
            Vec::new()
        };

        let width = src_grid[0].len();
        let uniform = width > 0
            && src_grid.iter().all(|r| r.len() == width)
            && down_grid.iter().all(|r| r.len() == width)
            && up_grid.iter().all(|r| r.len() == width);

        if uniform {
            let len = src_grid.len() as i64;
            let up_len = up_grid.len() as i64;
            for c in 0..width {
                let samples: Vec<(Pos, Cell)> =
                    src_grid.iter().map(|row| (row[c], book.cell(sheet, row[c]))).collect();
                let trend = numeric_trend(&samples);
                for (idx, row) in down_grid.iter().enumerate() {
                    let dst = row[c];
                    let offset = len + idx as i64;
                    writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                }
                for (idx, row) in up_grid.iter().enumerate() {
                    let dst = row[c];
                    let offset = idx as i64 - up_len;
                    writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                }
            }
        } else {
            // 列ごとに結合の形が違う場合は、列ごとに結合を1つと数えて埋める。
            let mut written: BTreeSet<Pos> = BTreeSet::new();
            for col in source.first.column..=source.last.column {
                let src_col = column_origins_visible(
                    merges,
                    source.first.row,
                    source.last.row,
                    col,
                    hidden,
                    None,
                );
                if src_col.is_empty() {
                    continue;
                }
                let samples: Vec<(Pos, Cell)> =
                    src_col.iter().map(|&p| (p, book.cell(sheet, p))).collect();
                let trend = numeric_trend(&samples);
                let len = samples.len() as i64;
                if target.last.row > source.last.row {
                    let down_col = column_origins_visible(
                        merges,
                        source.last.row + 1,
                        target.last.row,
                        col,
                        hidden,
                        Some(&src_seen),
                    );
                    for (idx, &dst) in down_col.iter().enumerate() {
                        if written.insert(dst) {
                            let offset = len + idx as i64;
                            writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                        }
                    }
                }
                if target.first.row < source.first.row {
                    let up_col = column_origins_visible(
                        merges,
                        target.first.row,
                        source.first.row - 1,
                        col,
                        hidden,
                        Some(&src_seen),
                    );
                    let up_len = up_col.len() as i64;
                    for (idx, &dst) in up_col.iter().enumerate() {
                        if written.insert(dst) {
                            let offset = idx as i64 - up_len;
                            writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                        }
                    }
                }
            }
        }
    } else if target.last.column > source.last.column || target.first.column < source.first.column {
        let right_grid = if target.last.column > source.last.column {
            let area = Area {
                first: Pos::new(source.first.row, source.last.column + 1),
                last: Pos::new(source.last.row, target.last.column),
            };
            filter_grid(merged::cell_grid_visible(merges, area, hidden), &src_seen)
        } else {
            Vec::new()
        };
        let left_grid = if target.first.column < source.first.column {
            let area = Area {
                first: Pos::new(source.first.row, target.first.column),
                last: Pos::new(source.last.row, source.first.column - 1),
            };
            filter_grid(merged::cell_grid_visible(merges, area, hidden), &src_seen)
        } else {
            Vec::new()
        };

        let height = src_grid.len();
        let uniform = (right_grid.is_empty() || right_grid.len() == height)
            && (left_grid.is_empty() || left_grid.len() == height);

        if uniform {
            for (r, src_row) in src_grid.iter().enumerate() {
                let samples: Vec<(Pos, Cell)> =
                    src_row.iter().map(|&p| (p, book.cell(sheet, p))).collect();
                if samples.is_empty() {
                    continue;
                }
                let trend = numeric_trend(&samples);
                let len = samples.len() as i64;
                if let Some(row) = right_grid.get(r) {
                    for (idx, &dst) in row.iter().enumerate() {
                        let offset = len + idx as i64;
                        writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                    }
                }
                if let Some(row) = left_grid.get(r) {
                    let left_len = row.len() as i64;
                    for (idx, &dst) in row.iter().enumerate() {
                        let offset = idx as i64 - left_len;
                        writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                    }
                }
            }
        } else {
            let mut written: BTreeSet<Pos> = BTreeSet::new();
            for row in source.first.row..=source.last.row {
                if hidden.contains(&row) {
                    continue;
                }
                let src_row =
                    row_origins(merges, row, source.first.column, source.last.column, None);
                if src_row.is_empty() {
                    continue;
                }
                let samples: Vec<(Pos, Cell)> =
                    src_row.iter().map(|&p| (p, book.cell(sheet, p))).collect();
                let trend = numeric_trend(&samples);
                let len = samples.len() as i64;
                if target.last.column > source.last.column {
                    let right_row = row_origins(
                        merges,
                        row,
                        source.last.column + 1,
                        target.last.column,
                        Some(&src_seen),
                    );
                    for (idx, &dst) in right_row.iter().enumerate() {
                        if written.insert(dst) {
                            let offset = len + idx as i64;
                            writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                        }
                    }
                }
                if target.first.column < source.first.column {
                    let left_row = row_origins(
                        merges,
                        row,
                        target.first.column,
                        source.first.column - 1,
                        Some(&src_seen),
                    );
                    let left_len = left_row.len() as i64;
                    for (idx, &dst) in left_row.iter().enumerate() {
                        if written.insert(dst) {
                            let offset = idx as i64 - left_len;
                            writes.push((dst, fill_step(&samples, trend, offset, len, dst)));
                        }
                    }
                }
            }
        }
    }

    writes
}

fn filter_grid(grid: Vec<Vec<Pos>>, exclude: &BTreeSet<Pos>) -> Vec<Vec<Pos>> {
    grid.into_iter()
        .map(|row| row.into_iter().filter(|pos| !exclude.contains(pos)).collect::<Vec<_>>())
        .filter(|row| !row.is_empty())
        .collect()
}

fn column_origins_visible(
    merges: &rust_crisp_sheet_core::style::Merges,
    r1: u32,
    r2: u32,
    col: u32,
    hidden: &BTreeSet<u32>,
    exclude: Option<&BTreeSet<Pos>>,
) -> Vec<Pos> {
    let mut seen: BTreeSet<Pos> = BTreeSet::new();
    let mut out = Vec::new();
    for row in r1..=r2 {
        if hidden.contains(&row) {
            continue;
        }
        let origin = merged::origin(merges, Pos::new(row, col));
        if exclude.is_some_and(|ex| ex.contains(&origin)) {
            continue;
        }
        if seen.insert(origin) {
            out.push(origin);
        }
    }
    out
}

fn row_origins(
    merges: &rust_crisp_sheet_core::style::Merges,
    row: u32,
    c1: u32,
    c2: u32,
    exclude: Option<&BTreeSet<Pos>>,
) -> Vec<Pos> {
    let mut seen: BTreeSet<Pos> = BTreeSet::new();
    let mut out = Vec::new();
    let mut col = c1;
    while col <= c2 {
        let sp = merged::span(merges, Pos::new(row, col));
        if exclude.is_none_or(|ex| !ex.contains(&sp.first)) && seen.insert(sp.first) {
            out.push(sp.first);
        }
        if sp.last.column >= c2 || sp.last.column == MAX_COLUMNS {
            break;
        }
        col = sp.last.column + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_crisp_sheet_core::Value;

    #[test]
    fn fill_down_and_right_translate_formulas_and_single_row() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        book.type_text(0, Pos::new(2, 1), "20").unwrap();
        book.type_text(0, Pos::new(1, 2), "=A1+1").unwrap();

        // 1行だけの Ctrl+D は上の行から写す。
        let single = plan_fill_down(&book, 0, Area::cell(Pos::new(2, 2)));
        book.set_cells(0, "下へフィル", single).unwrap();
        assert_eq!(book.formula(0, Pos::new(2, 2)).as_deref(), Some("=A2+1"));
        assert_eq!(book.value(0, Pos::new(2, 2)), Value::Number(21.));

        // 複数列の Ctrl+R。
        let right = plan_fill_right(&book, 0, Area { first: Pos::new(1, 2), last: Pos::new(2, 3) });
        book.set_cells(0, "右へフィル", right).unwrap();
        assert_eq!(book.formula(0, Pos::new(1, 3)).as_deref(), Some("=B1+1"));
        assert_eq!(book.value(0, Pos::new(1, 3)), Value::Number(12.));
    }

    #[test]
    fn autofill_arithmetic_series_formulas_and_repetition() {
        let mut book = Book::new();
        // 等差数列（10, 20 -> 30, 40）
        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        book.type_text(0, Pos::new(2, 1), "20").unwrap();
        // 文字の繰り返し（月, 火 -> 月, 火）
        book.type_text(0, Pos::new(1, 2), "月").unwrap();
        book.type_text(0, Pos::new(2, 2), "火").unwrap();
        // 数式のずらし
        book.type_text(0, Pos::new(1, 3), "=A1*2").unwrap();
        book.type_text(0, Pos::new(2, 3), "=A2*2").unwrap();

        let source = Area { first: Pos::new(1, 1), last: Pos::new(2, 3) };
        let target = autofill_target(source, Pos::new(4, 3));
        let writes = plan_autofill(&book, 0, source, target);
        book.set_cells(0, "フィル", writes).unwrap();

        assert_eq!(book.value(0, Pos::new(3, 1)), Value::Number(30.));
        assert_eq!(book.value(0, Pos::new(4, 1)), Value::Number(40.));
        assert_eq!(book.value(0, Pos::new(3, 2)), Value::Text("月".into()));
        assert_eq!(book.value(0, Pos::new(4, 2)), Value::Text("火".into()));
        assert_eq!(book.value(0, Pos::new(3, 3)), Value::Number(60.));
        assert_eq!(book.value(0, Pos::new(4, 3)), Value::Number(80.));

        // 1回の「元に戻す」ですべて戻る。
        book.undo().unwrap();
        assert_eq!(book.value(0, Pos::new(3, 1)), Value::Empty);
        assert_eq!(book.value(0, Pos::new(4, 3)), Value::Empty);
    }

    #[test]
    fn autofill_up_and_left_with_negative_step() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(3, 1), "10").unwrap();
        book.type_text(0, Pos::new(4, 1), "15").unwrap();
        let source = Area { first: Pos::new(3, 1), last: Pos::new(4, 1) };
        let target = autofill_target(source, Pos::new(1, 1));
        let writes = plan_autofill(&book, 0, source, target);
        book.set_cells(0, "フィル", writes).unwrap();
        assert_eq!(book.value(0, Pos::new(2, 1)), Value::Number(5.));
        assert_eq!(book.value(0, Pos::new(1, 1)), Value::Number(0.));
    }

    #[test]
    fn fill_down_right_and_autofill_with_two_row_merges() {
        let mut book = Book::new();
        // 2行結合の列A（連番元）と列B（数式）
        book.merge_cells(0, Area::parse("A1:A2").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("A3:A4").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("A5:A6").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("A7:A8").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("B1:B2").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("B3:B4").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("B5:B6").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("B7:B8").unwrap()).unwrap();

        book.type_text(0, Pos::new(1, 1), "10").unwrap();
        book.type_text(0, Pos::new(3, 1), "20").unwrap();
        book.type_text(0, Pos::new(1, 2), "=A1*2").unwrap();
        book.type_text(0, Pos::new(3, 2), "=A3*2").unwrap();

        // つまみフィル：2行結合→2行結合で連番（30, 40）と数式が左上にだけ入る。
        let source = Area::parse("A1:B4").unwrap();
        let target = autofill_target(source, Pos::new(8, 2));
        let writes = plan_autofill(&book, 0, source, target);
        assert_eq!(writes.len(), 4);
        book.set_cells(0, "フィル", writes).unwrap();
        assert_eq!(book.value(0, Pos::new(5, 1)), Value::Number(30.));
        assert_eq!(book.value(0, Pos::new(7, 1)), Value::Number(40.));
        assert_eq!(book.formula(0, Pos::new(5, 2)).as_deref(), Some("=A5*2"));
        assert_eq!(book.value(0, Pos::new(5, 2)), Value::Number(60.));
        assert_eq!(book.formula(0, Pos::new(7, 2)).as_deref(), Some("=A7*2"));
        assert_eq!(book.value(0, Pos::new(7, 2)), Value::Number(80.));
        // 非左上セルは空のまま。
        assert_eq!(book.value(0, Pos::new(6, 1)), Value::Empty);
        assert_eq!(book.value(0, Pos::new(8, 2)), Value::Empty);

        // Ctrl+R：2行結合の列Bから右の2行結合（C1:D2）へ1論理列として写す。
        book.merge_cells(0, Area::parse("C1:D2").unwrap()).unwrap();
        let right = plan_fill_right(&book, 0, Area::parse("B1:D2").unwrap());
        assert_eq!(right.len(), 1);
        assert_eq!(right[0].0, Pos::new(1, 3));
        book.set_cells(0, "右へフィル", right).unwrap();
        assert_eq!(book.formula(0, Pos::new(1, 3)).as_deref(), Some("=B1*2"));
        assert_eq!(book.value(0, Pos::new(2, 3)), Value::Empty);
        assert_eq!(book.value(0, Pos::new(1, 4)), Value::Empty);
    }

    #[test]
    fn fill_across_different_merge_sizes_and_single_merged_selection() {
        let mut book = Book::new();
        // 1行ずつ（A1=1, A2=2）から、3行結合（A3:A5, A6:A8）へつまみフィル。
        book.type_text(0, Pos::new(1, 1), "1").unwrap();
        book.type_text(0, Pos::new(2, 1), "2").unwrap();
        book.merge_cells(0, Area::parse("A3:A5").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("A6:A8").unwrap()).unwrap();

        let writes =
            plan_autofill(&book, 0, Area::parse("A1:A2").unwrap(), Area::parse("A1:A8").unwrap());
        assert_eq!(writes.len(), 2);
        book.set_cells(0, "フィル", writes).unwrap();
        assert_eq!(book.value(0, Pos::new(3, 1)), Value::Number(3.));
        assert_eq!(book.value(0, Pos::new(6, 1)), Value::Number(4.));
        assert_eq!(book.value(0, Pos::new(4, 1)), Value::Empty);
        assert_eq!(book.value(0, Pos::new(7, 1)), Value::Empty);

        // 3行結合（A3:A8 = 3, 4）から、結合なし（A9, A10）へつまみフィル。
        let down_plain =
            plan_autofill(&book, 0, Area::parse("A3:A8").unwrap(), Area::parse("A3:A10").unwrap());
        assert_eq!(down_plain.len(), 2);
        book.set_cells(0, "フィル", down_plain).unwrap();
        assert_eq!(book.value(0, Pos::new(9, 1)), Value::Number(5.));
        assert_eq!(book.value(0, Pos::new(10, 1)), Value::Number(6.));

        // Ctrl+D：1つの3行結合セル（C4:C6）だけを選んだとき、上の結合（C1:C3）から左上に写す。
        book.merge_cells(0, Area::parse("C1:C3").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("C4:C6").unwrap()).unwrap();
        book.type_text(0, Pos::new(1, 3), "=A1+100").unwrap();
        let single_down = plan_fill_down(&book, 0, Area::parse("C4:C6").unwrap());
        assert_eq!(single_down.len(), 1);
        assert_eq!(single_down[0].0, Pos::new(4, 3));
        book.set_cells(0, "下へフィル", single_down).unwrap();
        assert_eq!(book.formula(0, Pos::new(4, 3)).as_deref(), Some("=A4+100"));
        assert_eq!(book.value(0, Pos::new(5, 3)), Value::Empty);

        // 不規則な結合（列Eは2行結合、列Fは結合なし）での縦オートフィル。
        book.merge_cells(0, Area::parse("E1:E2").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("E3:E4").unwrap()).unwrap();
        book.merge_cells(0, Area::parse("E5:E6").unwrap()).unwrap();
        book.type_text(0, Pos::new(1, 5), "1").unwrap();
        book.type_text(0, Pos::new(3, 5), "2").unwrap();
        book.type_text(0, Pos::new(1, 6), "10").unwrap();
        book.type_text(0, Pos::new(2, 6), "20").unwrap();
        book.type_text(0, Pos::new(3, 6), "30").unwrap();
        book.type_text(0, Pos::new(4, 6), "40").unwrap();
        let irregular =
            plan_autofill(&book, 0, Area::parse("E1:F4").unwrap(), Area::parse("E1:F6").unwrap());
        book.set_cells(0, "フィル", irregular).unwrap();
        assert_eq!(book.value(0, Pos::new(5, 5)), Value::Number(3.));
        assert_eq!(book.value(0, Pos::new(6, 5)), Value::Empty);
        assert_eq!(book.value(0, Pos::new(5, 6)), Value::Number(50.));
        assert_eq!(book.value(0, Pos::new(6, 6)), Value::Number(60.));
    }
}
