//! 書式の描画判定・色のコントラスト・結合セルの選択と移動・表示形式の候補（GPUI 非依存）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use table_editor_core::Area;
use table_editor_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use table_editor_core::style::{CellStyle, Color, Horizontal, Merges};

use crate::grid::batch::MoveDir;
use crate::grid::document::{CachedCell, CellKind, Selection};

/// 既定の書体名（core の CellStyle::default() と同じ）。
pub const CORE_DEFAULT_FONT: &str = table_editor_core::style::DEFAULT_FONT;
/// 画面の標準書体（AppleStyle.md に従う）。
pub const UI_DEFAULT_FONT: &str = "Yu Gothic UI";

/// 表示形式の選択肢。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NumberFormatPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub format: Option<&'static str>,
    pub sample: &'static str,
}

pub const NUMBER_FORMAT_PRESETS: &[NumberFormatPreset] = &[
    NumberFormatPreset { id: "general", label: "標準", format: None, sample: "1234.5" },
    NumberFormatPreset {
        id: "int",
        label: "桁区切り（整数）",
        format: Some("#,##0"),
        sample: "1,235",
    },
    NumberFormatPreset {
        id: "dec2",
        label: "数値（小数2桁）",
        format: Some("#,##0.00"),
        sample: "1,234.50",
    },
    NumberFormatPreset {
        id: "yen", label: "通貨（円）", format: Some("¥#,##0"), sample: "¥1,235"
    },
    NumberFormatPreset {
        id: "pct", label: "パーセント", format: Some("0.0%"), sample: "12.5%"
    },
    NumberFormatPreset {
        id: "date",
        label: "日付（西暦）",
        format: Some("yyyy/m/d"),
        sample: "2026/12/28",
    },
    NumberFormatPreset {
        id: "wareki",
        label: "日付（和暦）",
        format: Some("ggge\"年\"m\"月\"d\"日\""),
        sample: "令和8年12月28日",
    },
    NumberFormatPreset { id: "time", label: "時刻", format: Some("h:mm"), sample: "18:00" },
    NumberFormatPreset { id: "text", label: "文字列", format: Some("@"), sample: "007" },
];

/// 書式ポップアップで選ぶ代表的な書体。
pub const FONT_PRESETS: &[&str] =
    &["Yu Gothic UI", "BIZ UDGothic", "Meiryo UI", "Calibri", "Arial"];

/// 書式ポップアップで選ぶ代表的な文字の大きさ（pt）。
pub const FONT_SIZE_PRESETS: &[f32] = &[9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 20.0, 24.0];

/// 書式ポップアップで選ぶ文字色・塗り色の見本（名前, 色）。
pub const COLOR_SWATCHES: &[(&str, Color)] = &[
    ("黒", Color::new(29, 29, 31)),
    ("濃灰", Color::new(102, 102, 109)),
    ("薄灰", Color::new(235, 235, 240)),
    ("白", Color::new(255, 255, 255)),
    ("赤", Color::new(200, 0, 19)),
    ("薄赤", Color::new(254, 226, 226)),
    ("橙", Color::new(217, 119, 6)),
    ("薄黄", Color::new(254, 243, 199)),
    ("緑", Color::new(22, 163, 74)),
    ("薄緑", Color::new(220, 252, 231)),
    ("青", Color::new(0, 104, 214)),
    ("薄青", Color::new(219, 234, 254)),
    ("紫", Color::new(147, 51, 234)),
    ("薄紫", Color::new(243, 232, 255)),
];

/// セルの書体名を画面用に解決する。既定は UI 標準書体を使う。
pub fn resolve_font_family(font_name: &str) -> &str {
    if font_name.is_empty() || font_name.eq_ignore_ascii_case(CORE_DEFAULT_FONT) {
        UI_DEFAULT_FONT
    } else {
        font_name
    }
}

/// セルの文字の大きさ（pt）を画面の px に直す。既定 11pt が AppleStyle の 13.5px になる。
pub fn font_size_px(pt: f32) -> f32 {
    let pt = if pt.is_finite() && pt > 0.0 { pt } else { 11.0 };
    (pt * (13.5 / 11.0)).clamp(8.0, 96.0)
}

/// sRGB（0..=255）の相対輝度（WCAG 2.1）。
pub fn relative_luminance(c: Color) -> f32 {
    let linear = |v: u8| {
        let s = f32::from(v) / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

/// 2色のコントラスト比（1.0〜21.0）。
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

const DARK_INK: Color = Color::new(29, 29, 31);
const LIGHT_INK: Color = Color::new(245, 245, 247);

/// 塗り色の上で確実に読める文字色（濃い墨か白のコントラストが高い方）を返す。
pub fn readable_ink_on(bg: Color) -> Color {
    if contrast_ratio(DARK_INK, bg) >= contrast_ratio(LIGHT_INK, bg) { DARK_INK } else { LIGHT_INK }
}

/// セルの描画文字色を決める。
/// - ダークテーマでは、利用者が文字色を指定していないセルだけ、テーマの色を使う。
/// - 塗りのあるセルでは、背景色に対して読める文字色（コントラスト比 3.0 以上）を保つ。
pub fn resolve_cell_text_color(
    style: &CellStyle,
    kind: CellKind,
    theme_text: Color,
    theme_danger: Color,
) -> Color {
    match (style.text_color, style.fill) {
        (Some(specified), Some(bg)) => {
            if contrast_ratio(specified, bg) >= 3.0 {
                specified
            } else {
                readable_ink_on(bg)
            }
        }
        (Some(specified), None) => specified,
        (None, Some(bg)) => {
            if kind == CellKind::Error && contrast_ratio(theme_danger, bg) >= 3.0 {
                theme_danger
            } else {
                readable_ink_on(bg)
            }
        }
        (None, None) => {
            if kind == CellKind::Error {
                theme_danger
            } else {
                theme_text
            }
        }
    }
}

/// 数値・日付が列幅に収まらないときに `###` で埋める文字列を返す。
/// 収まるか、折り返し有効・文字セルなら `None`。
pub fn overflow_hashes(
    kind: CellKind,
    wrap: bool,
    text_width: f32,
    available_width: f32,
    hash_width: f32,
) -> Option<String> {
    if wrap || kind != CellKind::Number {
        return None;
    }
    if text_width <= available_width + 0.5 {
        return None;
    }
    let unit = hash_width.max(6.0);
    let count = ((available_width / unit).floor() as usize).clamp(1, 32);
    Some("#".repeat(count))
}

/// 塗りのないセルの文字色。下地に沈む色は、読める所まで下地と逆の側へ寄せる。
/// 黒と決めてある文字も、ダークでは見えるようにする。
pub fn readable_text_on(color: Color, ground: Color) -> Color {
    let ink = readable_ink_on(ground);
    let mix = |from: u8, to: u8, part: f32| {
        (f32::from(from) + (f32::from(to) - f32::from(from)) * part).round() as u8
    };
    (0..=10)
        .map(|step| step as f32 / 10.)
        .map(|part| {
            Color::new(
                mix(color.r, ink.r, part),
                mix(color.g, ink.g, part),
                mix(color.b, ink.b, part),
            )
        })
        .find(|mixed| contrast_ratio(*mixed, ground) >= 3.)
        .unwrap_or(ink)
}

/// 表示形式のない数を、`fits` に収まるまで小数を丸めた文字。整数の部分が収まらなければ `None`。
pub fn rounded_to_fit(number: f64, fits: impl Fn(&str) -> bool) -> Option<String> {
    if !number.is_finite() || number.abs() >= 1e15 {
        return None;
    }
    (0..=9)
        .rev()
        .map(|digits| {
            // Excel と同じく、5 は大きい方へ丸める。
            let unit = 10f64.powi(digits as i32);
            let text = format!("{:.digits$}", (number * unit).round() / unit);
            let text =
                if digits > 0 { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
            if text == "-0" { "0".to_owned() } else { text.to_owned() }
        })
        .find(|text| fits(text))
}

/// 文字の折り返し（`wrap == true`）用に行分割する。
/// 改行コードで分けたうえで、`measure` が `max_width` を超える位置で折る。
pub fn wrap_text_lines(
    text: &str,
    max_width: f32,
    mut measure: impl FnMut(&str) -> f32,
) -> Vec<String> {
    let limit = max_width.max(12.0);
    let mut lines = Vec::new();
    for raw_line in text.split('\n') {
        let raw_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if raw_line.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut current = String::new();
        for ch in raw_line.chars() {
            let mut candidate = current.clone();
            candidate.push(ch);
            if !current.is_empty() && measure(&candidate) > limit {
                lines.push(std::mem::take(&mut current));
                current.push(ch);
            } else {
                current = candidate;
            }
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// 同じ行で「選択範囲内で中央（`Horizontal::CenterAcross`）」が連続する列の範囲 `(first_col, last_col)` を返す。
/// `pos` が先頭の非空セルで、右隣以降に `CenterAcross` かつ空のセルが続く場合に `Some` を返す。
pub fn center_across_span(
    row: u32,
    col: u32,
    max_col: u32,
    is_non_empty: impl Fn(Pos) -> bool,
    style_at: impl Fn(Pos) -> Arc<CellStyle>,
) -> Option<(u32, u32)> {
    let start_pos = Pos::new(row, col);
    if style_at(start_pos).horizontal != Horizontal::CenterAcross || !is_non_empty(start_pos) {
        return None;
    }
    let mut end = col;
    while end < max_col {
        let next = Pos::new(row, end + 1);
        if style_at(next).horizontal != Horizontal::CenterAcross || is_non_empty(next) {
            break;
        }
        end += 1;
    }
    Some((col, end))
}

/// 左寄せ・標準のテキストセルが右隣の空セルへはみ出せる最終列を返す。
/// 折り返し有効・結合セル・数値などでははみ出さない（元の `col` を返す）。
#[allow(clippy::too_many_arguments)]
pub fn text_spill_last_col(
    row: u32,
    col: u32,
    max_col: u32,
    kind: CellKind,
    style: &CellStyle,
    is_merged: bool,
    cells: &BTreeMap<Pos, CachedCell>,
    pending: &BTreeMap<Pos, String>,
    merges: &[Area],
) -> u32 {
    if is_merged || style.wrap || kind != CellKind::Text {
        return col;
    }
    if !matches!(style.horizontal, Horizontal::General | Horizontal::Left) {
        return col;
    }
    let mut last = col;
    while last < max_col {
        let next = Pos::new(row, last + 1);
        let occupied = cells.contains_key(&next)
            || pending.get(&next).is_some_and(|s| !s.is_empty())
            || merges.iter().any(|m| m.contains(next));
        if occupied {
            break;
        }
        last += 1;
    }
    last
}

/// 結合セルを丸ごと含むように範囲を広げる。
pub fn expand_area_for_merges(area: Area, merges: &Merges) -> Area {
    if merges.is_empty() {
        return area;
    }
    let mut cur = Area {
        first: Pos::new(area.first.row.min(area.last.row), area.first.column.min(area.last.column)),
        last: Pos::new(area.first.row.max(area.last.row), area.first.column.max(area.last.column)),
    };
    loop {
        let mut expanded = cur;
        for m in merges.intersecting(cur) {
            expanded.first.row = expanded.first.row.min(m.first.row);
            expanded.first.column = expanded.first.column.min(m.first.column);
            expanded.last.row = expanded.last.row.max(m.last.row);
            expanded.last.column = expanded.last.column.max(m.last.column);
        }
        if expanded == cur {
            return cur;
        }
        cur = expanded;
    }
}

/// 単一セルへの移動を、結合セルなら結合全体＋左上アクティブにそろえる。
pub fn selection_for_cell(pos: Pos, merges: &Merges) -> Selection {
    if let Some(m) = merges.find(pos) {
        Selection { anchor: m.first, focus: m.last, active: m.first }
    } else {
        Selection::cell(pos)
    }
}

/// 範囲選択（Shift やドラッグ）の結果を、結合セルが分断されないようにそろえる。
pub fn selection_extended_for_merges(anchor: Pos, focus: Pos, merges: &Merges) -> Selection {
    let raw = Area {
        first: Pos::new(anchor.row.min(focus.row), anchor.column.min(focus.column)),
        last: Pos::new(anchor.row.max(focus.row), anchor.column.max(focus.column)),
    };
    let expanded = expand_area_for_merges(raw, merges);
    if expanded == raw {
        let active = merges.find(anchor).map_or(anchor, |m| m.first);
        Selection { anchor, focus, active }
    } else {
        let active = merges.find(expanded.first).map_or(expanded.first, |m| m.first);
        Selection { anchor: expanded.first, focus: expanded.last, active }
    }
}

/// フィルターの隠れた行を飛ばしながら、1行上または下へ移動する。
pub fn next_visible_row(row: u32, delta: i32, hidden: &BTreeSet<u32>) -> u32 {
    if delta == 0 {
        return row.clamp(1, MAX_ROWS);
    }
    let mut cur = row;
    let step_down = delta > 0;
    let steps = delta.unsigned_abs();
    for _ in 0..steps {
        if step_down {
            let mut next = cur.saturating_add(1).min(MAX_ROWS);
            while next < MAX_ROWS && hidden.contains(&next) {
                next += 1;
            }
            if hidden.contains(&next) {
                break;
            }
            cur = next;
        } else {
            let mut next = cur.saturating_sub(1).max(1);
            while next > 1 && hidden.contains(&next) {
                next -= 1;
            }
            if hidden.contains(&next) {
                break;
            }
            cur = next;
        }
    }
    cur
}

/// 結合セルと隠れた行を考慮した1歩分の矢印移動先。
pub fn step_arrow_target(base: Pos, dir: MoveDir, merges: &Merges, hidden: &BTreeSet<u32>) -> Pos {
    let origin = merges.find(base);
    let candidate = match dir {
        MoveDir::Up => {
            let start = origin.map_or(base.row, |m| m.first.row);
            Pos::new(next_visible_row(start, -1, hidden), base.column)
        }
        MoveDir::Down => {
            let start = origin.map_or(base.row, |m| m.last.row);
            Pos::new(next_visible_row(start, 1, hidden), base.column)
        }
        MoveDir::Left => {
            let start = origin.map_or(base.column, |m| m.first.column);
            Pos::new(base.row, start.saturating_sub(1).max(1))
        }
        MoveDir::Right => {
            let start = origin.map_or(base.column, |m| m.last.column);
            Pos::new(base.row, start.saturating_add(1).min(MAX_COLUMNS))
        }
    };
    merges.find(candidate).map_or(candidate, |m| m.first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use table_editor_core::style::StylePatch;

    #[test]
    fn dark_text_becomes_readable_and_numbers_round_to_fit() {
        let dark = Color::new(36, 36, 40);
        assert!(contrast_ratio(readable_text_on(Color::BLACK, dark), dark) >= 3.);
        let red = readable_text_on(Color::new(192, 0, 0), dark);
        assert!(red.r > red.g && contrast_ratio(red, dark) >= 3.);
        assert_eq!(readable_text_on(Color::BLACK, Color::WHITE), Color::BLACK);

        let fit = |number, most: usize| rounded_to_fit(number, |text| text.len() <= most);
        assert_eq!(fit(2.055_555_555, 6).as_deref(), Some("2.0556"));
        assert_eq!(fit(-0.004, 3).as_deref(), Some("0"));
        assert_eq!(fit(1234.5, 4).as_deref(), Some("1235"));
        assert_eq!(fit(123_456., 4), None);
    }

    #[test]
    fn dark_theme_uses_theme_color_only_for_unspecified_and_keeps_fill_readable() {
        let dark_text = Color::new(245, 245, 247);
        let dark_danger = Color::new(255, 107, 99);
        let base = CellStyle::default();

        // ダークテーマ・未指定 → テーマの文字色。
        assert_eq!(
            resolve_cell_text_color(&base, CellKind::Text, dark_text, dark_danger),
            dark_text
        );

        // 利用者が明示的に指定した文字色（塗りなし）→ 指定色を保つ。
        let custom_blue = Color::new(0, 104, 214);
        let with_color =
            base.patched(&StylePatch { text_color: Some(Some(custom_blue)), ..Default::default() });
        assert_eq!(
            resolve_cell_text_color(&with_color, CellKind::Text, dark_text, dark_danger),
            custom_blue
        );

        // 明るい黄色の塗り＋文字色未指定 → ダークテーマでも暗い文字で読める。
        let light_yellow = Color::new(254, 243, 199);
        let yellow_fill =
            base.patched(&StylePatch { fill: Some(Some(light_yellow)), ..Default::default() });
        let ink = resolve_cell_text_color(&yellow_fill, CellKind::Text, dark_text, dark_danger);
        assert!(contrast_ratio(ink, light_yellow) >= 4.5);

        // 濃い紺の塗り＋暗い文字色（コントラスト不足）→ 明るい文字へ補正して読めるようにする。
        let dark_navy = Color::new(15, 23, 42);
        let low_contrast = base.patched(&StylePatch {
            fill: Some(Some(dark_navy)),
            text_color: Some(Some(Color::new(20, 20, 25))),
            ..Default::default()
        });
        let fixed = resolve_cell_text_color(&low_contrast, CellKind::Text, dark_text, dark_danger);
        assert!(contrast_ratio(fixed, dark_navy) >= 4.5);
    }

    #[test]
    fn overflow_hashes_triggers_only_for_unwrapped_numbers() {
        assert_eq!(overflow_hashes(CellKind::Number, false, 90.0, 40.0, 8.0), Some("#####".into()));
        assert_eq!(overflow_hashes(CellKind::Number, false, 30.0, 40.0, 8.0), None);
        assert_eq!(overflow_hashes(CellKind::Number, true, 90.0, 40.0, 8.0), None);
        assert_eq!(overflow_hashes(CellKind::Text, false, 90.0, 40.0, 8.0), None);
    }

    #[test]
    fn center_across_and_text_spill_stop_at_non_empty_neighbors() {
        let ca = Arc::new(CellStyle::default().patched(&StylePatch {
            horizontal: Some(Horizontal::CenterAcross),
            ..Default::default()
        }));
        let plain = Arc::new(CellStyle::default());
        let span = center_across_span(
            1,
            2,
            10,
            |p| p == Pos::new(1, 2) || p == Pos::new(1, 5),
            |p| if (2..=5).contains(&p.column) { Arc::clone(&ca) } else { Arc::clone(&plain) },
        );
        // 列2に値があり、列3・列4が空で CenterAcross、列5に値があるため 2..=4。
        assert_eq!(span, Some((2, 4)));

        let mut cells = BTreeMap::new();
        cells.insert(
            Pos::new(1, 1),
            CachedCell {
                text: "長い文字".into(),
                kind: CellKind::Text,
                is_date: false,
                general: None,
            },
        );
        cells.insert(
            Pos::new(1, 4),
            CachedCell { text: "壁".into(), kind: CellKind::Text, is_date: false, general: None },
        );
        let last = text_spill_last_col(
            1,
            1,
            10,
            CellKind::Text,
            &plain,
            false,
            &cells,
            &BTreeMap::new(),
            &[],
        );
        assert_eq!(last, 3);
    }

    #[test]
    fn merges_and_hidden_rows_guide_selection_and_arrow_steps() {
        let mut merges = Merges::new();
        merges.add(Area { first: Pos::new(2, 2), last: Pos::new(3, 4) }).unwrap();
        let hidden = BTreeSet::from([4u32, 5u32]);

        // 結合セルの内側を選ぶと結合全体が選択され、active は左上。
        let sel = selection_for_cell(Pos::new(3, 3), &merges);
        assert_eq!(sel.area(), Area { first: Pos::new(2, 2), last: Pos::new(3, 4) });
        assert_eq!(sel.active, Pos::new(2, 2));

        // 結合セルから右へ移動すると結合の右隣（列5）へ、下へ移動すると隠れ行 4,5 を飛ばして6行目へ。
        assert_eq!(
            step_arrow_target(Pos::new(2, 2), MoveDir::Right, &merges, &hidden),
            Pos::new(2, 5)
        );
        assert_eq!(
            step_arrow_target(Pos::new(2, 2), MoveDir::Down, &merges, &hidden),
            Pos::new(6, 2)
        );
        // 6行目から上へ移動すると隠れ行 5,4 を飛ばして結合セルの左上 B2 へ。
        assert_eq!(
            step_arrow_target(Pos::new(6, 2), MoveDir::Up, &merges, &hidden),
            Pos::new(2, 2)
        );
    }

    #[test]
    fn wrap_text_lines_breaks_on_newlines_and_width() {
        let lines =
            wrap_text_lines("あいうえお\nかき", 20.0, |s| (s.chars().count() as f32) * 10.0);
        assert_eq!(lines, vec!["あい", "うえ", "お", "かき"]);
    }
}
