//! フィル（Ctrl+D・Ctrl+R・選択の右下のつまみのドラッグ）。
//! 値の繰り返し、数式の相対参照のずらし、数値の等差を扱う。

use std::collections::BTreeSet;

use table_editor_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use table_editor_core::{Area, Book, Cell, Content, refs};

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

#[cfg(test)]
mod tests {
    use super::*;
    use table_editor_core::Value;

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
}
