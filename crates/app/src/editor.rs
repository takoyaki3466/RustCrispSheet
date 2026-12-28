//! 「\」の書体を替える処理。widgets.rs と input.rs が使う。
//! Yu Gothic UI は「\」を「¥」の形で描くため、ファイルの場所などを出すときに要る。

use gpui::{TextRun, font};

const BACKSLASH_FONT: &str = "Consolas";

/// 「\\」のところだけ書体を替える。
pub fn backslashes(text: &str, runs: Vec<TextRun>) -> Vec<TextRun> {
    if !text.contains('\\') {
        return runs;
    }
    let mut result = Vec::with_capacity(runs.len() * 2);
    let mut at = 0;
    for run in runs {
        let end = at + run.len;
        while at < end {
            let special = text.as_bytes()[at] == b'\\';
            let length = text.as_bytes()[at..end]
                .iter()
                .take_while(|byte| (**byte == b'\\') == special)
                .count();
            let font = if special { font(BACKSLASH_FONT) } else { run.font.clone() };
            result.push(TextRun { len: length, font, ..run.clone() });
            at += length;
        }
    }
    result
}
