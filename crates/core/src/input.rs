//! 打ち込まれた文字の解釈。
//!
//! 方針：打った文字を勝手に別のものへ変えない。数値にするのは、数値にしても見た目と
//! 桁が失われないときだけ。日付への変換は、列の型に「日付」を選んだときだけ行う。

use crate::date;

/// 列の型。何も選ばなければ `Auto`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColumnKind {
    /// 明らかな数値だけを数値にし、残りは文字のままにする。
    #[default]
    Auto,
    /// 数式も含めて、すべて文字のままにする。
    Text,
    /// 通貨の記号、先頭の0、指数も数値として読む。
    Number,
    /// 日付と時刻を読む。
    Date,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Empty,
    Text(String),
    /// `format` は、打ったときの見た目を保つための表示形式。
    Number {
        value: f64,
        format: Option<String>,
    },
    Bool(bool),
    /// 先頭の `=` を含む。
    Formula(String),
}

/// これを超える桁は f64 と Excel の両方で失われる。
const MAX_DIGITS: usize = 15;

pub fn interpret(text: &str, kind: ColumnKind) -> Input {
    if text.is_empty() {
        return Input::Empty;
    }
    let as_text = || Input::Text(text.to_owned());
    if kind == ColumnKind::Text {
        return as_text();
    }
    // 先頭の「'」は、Excel と同じく「文字として扱う」の印。
    if let Some(rest) = text.strip_prefix('\'') {
        return Input::Text(rest.to_owned());
    }
    if let Some(rest) = text.strip_prefix(['=', '＝'])
        && !rest.trim().is_empty()
    {
        return Input::Formula(format!("={rest}"));
    }
    match text {
        "TRUE" => return Input::Bool(true),
        "FALSE" => return Input::Bool(false),
        _ => {}
    }
    let plain = half_width(text.trim());
    let number = match kind {
        ColumnKind::Date => date::parse(&plain, date::this_year())
            .map(|found| (found.serial, Some(found.format.to_owned())))
            .or_else(|| auto_number(&plain)),
        ColumnKind::Number => auto_number(&plain).or_else(|| loose_number(&plain)),
        _ => auto_number(&plain),
    };
    number.map_or_else(as_text, |(value, format)| Input::Number { value, format })
}

/// CSV の1つの欄を読む。書き出すと元の文字に戻るものだけを、数値と真偽の値にする。
/// 数式も文字のまま残す（開いただけで計算されたり、保存で消えたりしないように）。
pub fn exact(text: &str) -> Input {
    let bytes = text.as_bytes();
    let plain = || Input::Text(text.to_owned());
    match bytes {
        [] => return Input::Empty,
        b"TRUE" => return Input::Bool(true),
        b"FALSE" => return Input::Bool(false),
        _ => {}
    }
    if bytes.len() > 20 || !(bytes[0].is_ascii_digit() || bytes[0] == b'-') {
        return plain();
    }
    if !bytes.iter().all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.' | b',' | b'%')) {
        return plain();
    }
    // いちばん多い、0で始まらない短い整数を先に片づける。
    if bytes.len() <= 15 && bytes[0] != b'0' && bytes.iter().all(u8::is_ascii_digit) {
        let whole = bytes.iter().fold(0u64, |sum, b| sum * 10 + u64::from(b - b'0'));
        return Input::Number { value: whole as f64, format: None };
    }
    auto_number(text).map_or_else(plain, |(value, format)| Input::Number { value, format })
}

/// 全角の数字と記号を半角にする。日本語入力のまま打った数値を読むため。
fn half_width(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            '￥' => '¥',
            '−' => '-',
            _ => c,
        })
        .collect()
}

/// 見た目を保ったまま数値にできるものだけを読む。
fn auto_number(text: &str) -> Option<(f64, Option<String>)> {
    let (body, percent) = match text.strip_suffix('%') {
        Some(body) => (body, true),
        None => (text, false),
    };
    let unsigned = body.strip_prefix('-').unwrap_or(body);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    // 「.5」「5.」は、数値かどうかがはっきりしない。
    if fraction.is_some_and(|f| f.is_empty() || !all_digits(f)) {
        return None;
    }
    let grouped = whole.contains(',');
    let digits = if grouped { ungroup(whole)? } else { whole.to_owned() };
    if digits.is_empty() || !all_digits(&digits) || (digits.len() > 1 && digits.starts_with('0')) {
        return None;
    }
    let fraction = fraction.unwrap_or_default();
    // 「-0」は 0 になり、打った文字と変わってしまう。
    let zero = digits == "0" && fraction.bytes().all(|b| b == b'0');
    if zero && body.starts_with('-') {
        return None;
    }
    let mut value = to_f64(body.starts_with('-'), &digits, fraction)?;
    if percent {
        value /= 100.;
    }
    // 末尾の0は数値にすると消えるので、表示形式で残す。
    let decimals = if percent || grouped || fraction.ends_with('0') { fraction.len() } else { 0 };
    let format = (percent || grouped || decimals > 0).then(|| {
        let mut format = String::from(if grouped { "#,##0" } else { "0" });
        if decimals > 0 {
            format.push('.');
            format.extend(std::iter::repeat_n('0', decimals));
        }
        if percent {
            format.push('%');
        }
        format
    });
    Some((value, format))
}

/// 列の型に「数値」を選んだときだけ使う、ゆるい読み方。
fn loose_number(text: &str) -> Option<(f64, Option<String>)> {
    let (text, bracketed) = match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) => (inner, true),
        None => (text, false),
    };
    let (text, minus) = match text.strip_prefix('-') {
        Some(rest) => (rest, true),
        None => (text.strip_prefix('+').unwrap_or(text), false),
    };
    if bracketed && minus {
        return None;
    }
    let (text, currency) = if let Some(rest) = text.strip_prefix(['¥', '\\']) {
        (rest, Some("\"¥\"#,##0"))
    } else if let Some(rest) = text.strip_prefix('$') {
        (rest, Some("\"$\"#,##0"))
    } else if let Some(rest) = text.strip_suffix('円') {
        (rest, Some("#,##0\"円\""))
    } else {
        (text, None)
    };
    let text = text.trim();
    let negative = minus || bracketed;
    if let Some((mantissa, exponent)) = text.split_once(['e', 'E']) {
        let (value, _) = loose_number(mantissa)?;
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if currency.is_some() || !all_digits(digits) || digits.is_empty() {
            return None;
        }
        let value = (value * 10f64.powi(exponent.parse().ok()?)).copysign(sign(negative));
        return value.is_finite().then(|| (value, Some("0.00E+00".to_owned())));
    }
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = if whole.contains(',') { ungroup(whole)? } else { whole.to_owned() };
    if digits.len() + fraction.len() == 0 || !all_digits(&digits) || !all_digits(fraction) {
        return None;
    }
    let format = currency.map(|c| {
        let places = if fraction.is_empty() {
            String::from("#,##0")
        } else {
            format!("#,##0.{}", "0".repeat(fraction.len()))
        };
        c.replace("#,##0", &places)
    });
    Some((to_f64(negative, &digits, fraction)?, format))
}

fn sign(negative: bool) -> f64 {
    if negative { -1. } else { 1. }
}

fn all_digits(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit())
}

/// 3桁ごとの区切りが正しいときだけ、「,」を外す。
fn ungroup(whole: &str) -> Option<String> {
    let mut parts = whole.split(',');
    let first = parts.next()?;
    let valid = (1..=3).contains(&first.len()) && parts.all(|part| part.len() == 3);
    valid.then(|| whole.replace(',', ""))
}

fn to_f64(negative: bool, digits: &str, fraction: &str) -> Option<f64> {
    let all = format!("{digits}{fraction}");
    let significant = all.trim_start_matches('0').trim_end_matches('0');
    // 末尾の0も、整数の部分なら桁として数える（16桁の番号を守るため）。
    let length =
        if fraction.is_empty() { digits.trim_start_matches('0').len() } else { significant.len() };
    if length > MAX_DIGITS {
        return None;
    }
    let value: f64 = format!("{digits}.{fraction}0").parse().ok()?;
    Some(value.abs() * sign(negative))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Input {
        Input::Text(s.to_owned())
    }

    fn number(value: f64, format: Option<&str>) -> Input {
        Input::Number { value, format: format.map(str::to_owned) }
    }

    #[test]
    fn auto_keeps_what_was_typed() {
        for typed in [
            "007",
            "00",
            "1-2",
            "3/4",
            "2026/12/28",
            "MARCH1",
            "SEPT2",
            "2E10",
            "1234567890123456",
            "1000000000000000",
            "-0",
            "-0.0",
            "+819012345678",
            "090-1234-5678",
            "1,23",
            "1,2345",
            ",123",
            ".5",
            "5.",
            "1.2.3",
            "true",
            "¥100",
            "0.1234567890123456",
            "００７",
            "=",
            " = ",
            "-",
            "%",
            "りんご",
            "NaN",
            "inf",
        ] {
            assert_eq!(interpret(typed, ColumnKind::Auto), text(typed), "{typed}");
        }
    }

    #[test]
    fn auto_reads_plain_numbers() {
        for (typed, value, format) in [
            ("0", 0., None),
            ("42", 42., None),
            ("-5", -5., None),
            ("0.5", 0.5, None),
            ("1.50", 1.5, Some("0.00")),
            ("1,234", 1234., Some("#,##0")),
            ("-1,234,567.80", -1234567.8, Some("#,##0.00")),
            ("12%", 0.12, Some("0%")),
            ("12.5%", 0.125, Some("0.0%")),
            ("123456789012345", 123456789012345., None),
            (" 12 ", 12., None),
            ("１２３", 123., None),
        ] {
            assert_eq!(interpret(typed, ColumnKind::Auto), number(value, format), "{typed}");
        }
    }

    #[test]
    fn exact_text_comes_back() {
        use crate::format::display;
        use crate::value::Value;
        let mut texts: Vec<String> = [
            "",
            "0",
            "-0",
            "007",
            "12",
            "-12.50",
            "1,234",
            "1,234.50",
            "12,34",
            "50%",
            "0.5%",
            "0.10%",
            "1-2",
            "=A1",
            "'x",
            " 12",
            "12 ",
            "１２",
            "TRUE",
            "true",
            "1e5",
            "+5",
            ".5",
            "5.",
            "999999999999999",
            "9999999999999999",
            "0.000000000000001",
            "0.00",
            "-0.00",
            "1,234%",
            "100,000,000.000",
            "-",
            "%",
            ",",
            "0.1000",
            "-1,000",
            "0.07%",
            "1.1%",
            "0.0000000000000000001",
            "123456789.12345678",
        ]
        .map(str::to_owned)
        .to_vec();
        for number in 0..5000u32 {
            let value = f64::from(number) * 0.37;
            texts.push(value.to_string());
            texts.push(format!("{value:.1}%"));
            texts.push(format!("-{value:.3}"));
        }
        for text in &texts {
            let (value, format) = match exact(text) {
                Input::Empty => (Value::Empty, None),
                Input::Text(text) => (Value::Text(text), None),
                Input::Bool(on) => (Value::Bool(on), None),
                Input::Number { value, format } => (Value::Number(value), format),
                Input::Formula(_) => panic!("{text}"),
            };
            assert_eq!(display(&value, format.as_deref()), *text);
        }
        assert_eq!(exact("12.5"), number(12.5, None));
        assert_eq!(exact("1,234"), number(1234., Some("#,##0")));
    }

    #[test]
    fn formulas_booleans_and_quotes() {
        assert_eq!(interpret("=A1+1", ColumnKind::Auto), Input::Formula("=A1+1".into()));
        assert_eq!(interpret("＝A1", ColumnKind::Auto), Input::Formula("=A1".into()));
        assert_eq!(interpret("TRUE", ColumnKind::Auto), Input::Bool(true));
        assert_eq!(interpret("'123", ColumnKind::Auto), text("123"));
        assert_eq!(interpret("", ColumnKind::Date), Input::Empty);
    }

    #[test]
    fn text_column_changes_nothing() {
        for typed in ["=A1", "12", "'x", "TRUE", " 1 "] {
            assert_eq!(interpret(typed, ColumnKind::Text), text(typed));
        }
    }

    #[test]
    fn number_column_is_looser() {
        for (typed, value, format) in [
            ("007", 7., None),
            ("+5", 5., None),
            (".5", 0.5, None),
            ("¥1,200", 1200., Some("\"¥\"#,##0")),
            ("￥１２００", 1200., Some("\"¥\"#,##0")),
            ("-$3.50", -3.5, Some("\"$\"#,##0.00")),
            ("1,200円", 1200., Some("#,##0\"円\"")),
            ("(300)", -300., None),
            ("2E3", 2000., Some("0.00E+00")),
        ] {
            assert_eq!(interpret(typed, ColumnKind::Number), number(value, format), "{typed}");
        }
        for typed in ["1234567890123456", "abc", "1-2", "(-3)", "1E999", "E5", "¥"] {
            assert_eq!(interpret(typed, ColumnKind::Number), text(typed), "{typed}");
        }
    }

    #[test]
    fn date_column_reads_dates_and_keeps_the_rest() {
        assert_eq!(interpret("2026/12/28", ColumnKind::Date), number(46384., Some("yyyy/mm/dd")));
        assert_eq!(interpret("2026/2/30", ColumnKind::Date), text("2026/2/30"));
        assert_eq!(interpret("未定", ColumnKind::Date), text("未定"));
    }
}
