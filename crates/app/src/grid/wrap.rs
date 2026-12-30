//! 文字の折り返し。セルの表示、行の高さの自動調整、入力欄が、同じ決まりで折る。

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use gpui::{Font, FontStyle, FontWeight, Pixels, SharedString, TextRun, Window, px};
use rust_crisp_sheet_core::style::CellStyle;
use unicode_segmentation::UnicodeSegmentation;

use crate::grid::style_ui::resolve_font_family;

/// 行の頭に置かない文字と、行の終わりに置かない文字。
const NOT_FIRST: &str =
    "、。，．・：；？！ー）］｝」』】〉》〕”’々ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮ％";
const NOT_LAST: &str = "（［｛「『【〈《〔“‘￥";

/// `text` を `width` で折り、行ごとの範囲（バイト）を返す。改行の文字は範囲に含めない。
/// 続く行の始まりが前の行の終わりと同じなら、改行ではなく折り返し。必ず1行以上を返す。
pub fn wrap(text: &str, width: f32, mut measure: impl FnMut(&str) -> f32) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut base = 0;
    for line in text.split('\n') {
        let body = line.strip_suffix('\r').unwrap_or(line);
        // `start` は行の始まり、`split` は最後に折れる所と、そこまでの幅。
        let (mut start, mut split, mut used) = (0, (0, 0.), 0.);
        let mut before: Option<&str> = None;
        for (at, part) in body.grapheme_indices(true) {
            if before.is_some_and(|before| can_split(before, part)) {
                split = (at, used);
            }
            let wide = measure(part);
            // 行の終わりの空白は、はみ出してもよい。
            if used + wide > width && at > start && !part.trim().is_empty() {
                if split.0 <= start {
                    split = (at, used);
                }
                lines.push(base + start..base + split.0);
                start = split.0;
                used -= split.1;
                split.1 = 0.;
            }
            used += wide;
            before = Some(part);
        }
        lines.push(base + start..base + body.len());
        base += line.len() + 1;
    }
    lines
}

/// 2つの文字の間で折ってよいか。英数字の語と、句読点の前では折らない。
fn can_split(before: &str, after: &str) -> bool {
    let latin = |part: &str| part.chars().next().is_some_and(|c| c < '\u{250}' && c > ' ');
    !(latin(before) && latin(after)
        || after.trim().is_empty()
        || NOT_FIRST.contains(after)
        || NOT_LAST.contains(before))
}

/// セルの文字の書体。
pub fn cell_font(style: &CellStyle) -> Font {
    Font {
        family: resolve_font_family(&style.font_name).to_owned().into(),
        weight: if style.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
        style: if style.italic { FontStyle::Italic } else { FontStyle::Normal },
        ..Default::default()
    }
}

/// セルの文字の、1行の高さ。
pub fn line_height(font_px: f32) -> f32 {
    (font_px * 1.32).max(16.)
}

/// 列の幅のうち、文字に使える幅。左右の余白は 6 ずつ、字下げは1つ 8。
pub fn text_width(column: f32, style: &CellStyle) -> f32 {
    (column - 12. - f32::from(style.indent) * 8.).max(4.)
}

type Table = HashMap<SharedString, f32>;

thread_local! {
    /// 書体と大きさごとの、文字の幅。
    static WIDTHS: RefCell<HashMap<(Font, u32), Table>> = RefCell::default();
}

/// 書体と大きさを決めて折る。文字の幅は1度だけ測る。
pub fn wrap_with_font(
    text: &str,
    width: f32,
    font: &Font,
    size: f32,
    window: &Window,
) -> Vec<Range<usize>> {
    WIDTHS.with_borrow_mut(|widths| {
        let table = widths.entry((font.clone(), size.to_bits())).or_default();
        wrap(text, width, |part| {
            if let Some(wide) = table.get(part) {
                return *wide;
            }
            let wide = shaped_width(part, font, px(size), window);
            table.insert(part.to_owned().into(), wide);
            wide
        })
    })
}

fn shaped_width(part: &str, font: &Font, size: Pixels, window: &Window) -> f32 {
    let run = TextRun {
        len: part.len(),
        font: font.clone(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(part.to_owned().into(), size, &[run], None).width.as_f32()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, width: f32) -> Vec<&str> {
        wrap(text, width, |part| if part.is_ascii() { 5. } else { 10. })
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn breaks_at_newlines_and_width() {
        assert_eq!(lines("あいうえお\nかき", 20.), ["あい", "うえ", "お", "かき"]);
        assert_eq!(lines("", 20.), [""]);
        assert_eq!(lines("a\r\n\nb\n", 20.), ["a", "", "b", ""]);
    }

    #[test]
    fn keeps_words_and_punctuation_together() {
        assert_eq!(lines("one two three", 30.), ["one ", "two ", "three"]);
        assert_eq!(lines("abcdefgh", 20.), ["abcd", "efgh"]);
        assert_eq!(lines("あいう。えお", 30.), ["あい", "う。え", "お"]);
        assert_eq!(lines("あい（うえ", 30.), ["あい", "（うえ"]);
        // 幅が1文字より狭くても、1文字ずつ進む。
        assert_eq!(lines("あい", 1.), ["あ", "い"]);
    }

    #[test]
    fn ranges_cover_the_text() {
        let text = "日本語 and English、まざった文。\n👨‍👩‍👧 が２行目";
        for width in [1., 12., 33., 80., 500.] {
            let all = wrap(text, width, |part| part.chars().count() as f32 * 7.);
            for pair in all.windows(2) {
                let between = &text[pair[0].end..pair[1].start];
                assert!(between.is_empty() || between == "\n", "{width} {between:?}");
            }
            assert_eq!((all[0].start, all.last().unwrap().end), (0, text.len()));
        }
    }
}
