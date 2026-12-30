//! テーブルへの参照（`表[列]`）を、セルの番地に直す。

use crate::address::Pos;
use crate::layout::Area;
use crate::refs::{bracket_end, is_word, quote_sheet, word_end};

/// 表（テーブル）の、参照に要る部分。
#[derive(Clone, Debug, PartialEq)]
pub struct TableRef {
    pub name: String,
    pub sheet: usize,
    pub sheet_name: String,
    pub area: Area,
    pub header: bool,
    pub totals: bool,
    pub columns: Vec<String>,
}

/// 文字と、「'」で囲んだ名前、`[ ]` の中を飛ばして、語ごとに `change` を呼ぶ。
/// `change` には、語と、その後ろの文字を渡す。`Some` なら、置き換える文字と、
/// 後ろの文字から読み飛ばす長さ。
pub fn words(text: &str, mut change: impl FnMut(&str, &str) -> Option<(String, usize)>) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let end = match c {
            '"' | '\'' => rest[1..].find(c).map_or(rest.len(), |end| end + 2),
            '[' => bracket_end(rest),
            _ if is_word(c) => {
                let end = word_end(rest);
                if let Some((new, skip)) = change(&rest[..end], &rest[end..]) {
                    out.push_str(&new);
                    at += end + skip;
                    continue;
                }
                end
            }
            _ => c.len_utf8(),
        };
        out.push_str(&rest[..end]);
        at += end;
    }
    out
}

/// テーブルへの参照を、セルの番地に直す。
pub fn areas(text: &str, tables: &[TableRef], sheet: usize, at: Pos) -> String {
    words(text, |word, after| {
        if after.starts_with(['(', '!']) {
            return None;
        }
        let table = tables.iter().find(|table| table.name.eq_ignore_ascii_case(word))?;
        let (inner, used) = if after.starts_with('[') {
            let end = bracket_end(after);
            (&after[1..end - 1], end)
        } else {
            ("", 0)
        };
        let place = table.place(inner, at)?;
        let prefix = if table.sheet == sheet {
            String::new()
        } else {
            format!("{}!", quote_sheet(&table.sheet_name))
        };
        Some((format!("{prefix}{place}"), used))
    })
}

/// `[#Data],[売上]:[費用]` を、項目に分ける。
fn items(inner: &str) -> Vec<String> {
    // 「[@列]」は、数式と同じ行の列。
    if let Some(rest) = inner.trim_start().strip_prefix('@') {
        let mut found = vec!["#This Row".to_owned()];
        found.extend(items(rest));
        return found;
    }
    let unescape = |text: &str| {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            out.extend(if c == '\'' { chars.next() } else { Some(c) });
        }
        out
    };
    if inner.is_empty() {
        return Vec::new();
    }
    if !inner.trim_start().starts_with('[') {
        return vec![unescape(inner)];
    }
    let mut found = Vec::new();
    let mut rest = inner;
    while let Some(start) = rest.find('[') {
        let end = start + bracket_end(&rest[start..]);
        found.push(unescape(&rest[start + 1..end - 1]));
        rest = &rest[end..];
    }
    found
}

impl TableRef {
    /// フィルターの対象。集計行を除く。
    pub fn filter_area(&self) -> Area {
        let mut area = self.area;
        area.last.row -= u32::from(self.totals);
        area
    }

    pub fn column(&self, name: &str) -> Option<u32> {
        let wanted = name.to_lowercase();
        let index = self.columns.iter().position(|column| column.to_lowercase() == wanted)?;
        Some(self.area.first.column + index as u32)
    }

    pub fn place(&self, inner: &str, at: Pos) -> Option<String> {
        let Area { first, last } = self.area;
        let data = (first.row + u32::from(self.header), last.row - u32::from(self.totals));
        let mut rows: Option<(u32, u32)> = None;
        let mut columns = Vec::new();
        let mut this_row = false;
        for item in items(inner) {
            let span = match item.to_ascii_lowercase().as_str() {
                "#all" => (first.row, last.row),
                "#data" => data,
                "#headers" if self.header => (first.row, first.row),
                "#totals" if self.totals => (last.row, last.row),
                "#headers" | "#totals" => return None,
                "#this row" => {
                    this_row = true;
                    (at.row, at.row)
                }
                _ => {
                    columns.push(self.column(&item)?);
                    continue;
                }
            };
            rows = Some(rows.map_or(span, |rows| (rows.0.min(span.0), rows.1.max(span.1))));
        }
        let (top, bottom) = rows.unwrap_or(data);
        let left = columns.first().copied().unwrap_or(first.column);
        let right = columns.last().copied().unwrap_or(last.column);
        if top > bottom {
            return None;
        }
        let cell = |row: u32, column: u32| {
            let name = crate::address::column_name(column);
            if this_row { format!("${name}{row}") } else { format!("${name}${row}") }
        };
        let (start, end) = (cell(top, left), cell(bottom, right));
        Some(if start == end { start } else { format!("{start}:{end}") })
    }
}

/// テーブルの中のセルで、テーブルの名前を省いた「[@列]」に、名前を補う。
pub fn with_table_name(text: &str, table: &str) -> String {
    let mut out = String::with_capacity(text.len() + table.len());
    let mut at = 0;
    let mut previous = ' ';
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let end = match c {
            '"' | '\'' => rest[1..].find(c).map_or(rest.len(), |end| end + 2),
            '[' => {
                let end = bracket_end(rest);
                // 「[1]Sheet1!A1」は、ほかのブックへの参照。
                let next = rest[end..].chars().next().unwrap_or(' ');
                if !is_word(previous) && previous != ']' && !is_word(next) && next != '\'' {
                    out.push_str(table);
                }
                end
            }
            _ if is_word(c) => word_end(rest),
            _ => c.len_utf8(),
        };
        out.push_str(&rest[..end]);
        previous = rest[..end].chars().next_back().unwrap_or(' ');
        at += end;
    }
    out
}
