//! 表示形式（`#,##0.00`、`yyyy/m/d` など）で、値を文字にする。

use crate::date;
use crate::value::Value;

/// 値を、表示形式に従って文字にする。形式がないか「標準」なら、桁を落とさずに書く。
pub fn display(value: &Value, format: Option<&str>) -> String {
    display_strict(value, format).unwrap_or_else(|| "#".repeat(8))
}

/// 値を表示形式に従って文字にする。日付の範囲外などで表現できないときは `None`。
pub(crate) fn display_strict(value: &Value, format: Option<&str>) -> Option<String> {
    let format = format.filter(|format| !is_general(format));
    match (value, format) {
        (Value::Number(number), Some(format)) => number_text(*number, format),
        (Value::Number(number), None) => Some(plain(*number)),
        (Value::Text(text), Some(format)) => Some(text_section(text, format)),
        _ => Some(value.to_string()),
    }
}

pub fn is_general(format: &str) -> bool {
    format.eq_ignore_ascii_case("general") || format == "G/標準" || format == "@"
}

/// 桁を落とさない、いちばん短い書き方。
pub fn plain(number: f64) -> String {
    let size = number.abs();
    if number == 0. {
        "0".to_owned()
    } else if (1e-20..1e21).contains(&size) {
        number.to_string()
    } else {
        let text = format!("{number:E}");
        if text.contains("E-") { text } else { text.replacen('E', "E+", 1) }
    }
}

/// 日付か時刻の表示形式か。
pub fn is_date(format: &str) -> bool {
    let parts = tokens(sections(format)[0]);
    parts.iter().any(|token| matches!(token, Token::Date(..) | Token::Elapsed(..)))
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Literal(String),
    /// `0`・`#`・`?`
    Digit(char),
    Point,
    Comma,
    Percent,
    /// 指数。`+` を必ず書くか。
    Exponent(bool),
    Text,
    General,
    /// 日付・時刻の文字と、その数。
    Date(char, usize),
    /// `[h]` のような、24時間を超える時間。
    Elapsed(char, usize),
    /// `AM/PM`
    Half(&'static str, &'static str),
    Slash,
}

/// `;` で分ける。文字の中と `[ ]` の中の `;` は数えない。
fn sections(format: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let (mut start, mut quoted, mut escaped) = (0, false, false);
    for (at, c) in format.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '"' => quoted = !quoted,
            '\\' | '_' | '*' if !quoted => escaped = true,
            ';' if !quoted => {
                found.push(&format[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&format[start..]);
    found
}

/// `[>=100]` の条件を満たすか。条件がなければ `None`。
fn condition(section: &str, number: f64) -> Option<bool> {
    section.split('[').skip(1).filter_map(|part| part.split(']').next()).find_map(|body| {
        let end = body.find(|c| !matches!(c, '<' | '>' | '='))?;
        let wanted: f64 = body[end..].trim().parse().ok()?;
        Some(match &body[..end] {
            "<" => number < wanted,
            "<=" => number <= wanted,
            ">" => number > wanted,
            ">=" => number >= wanted,
            "=" => number == wanted,
            "<>" => number != wanted,
            _ => return None,
        })
    })
}

fn tokens(section: &str) -> Vec<Token> {
    let mut found: Vec<Token> = Vec::new();
    let literal = |found: &mut Vec<Token>, text: &str| match found.last_mut() {
        Some(Token::Literal(last)) => last.push_str(text),
        _ => found.push(Token::Literal(text.to_owned())),
    };
    let mut rest = section;
    while let Some(c) = rest.chars().next() {
        let lower = rest.to_ascii_lowercase();
        let run = |c: char| rest.chars().take_while(|next| next.eq_ignore_ascii_case(&c)).count();
        let mut used = c.len_utf8();
        match c {
            '"' => {
                let end = rest[1..].find('"').map_or(rest.len(), |end| end + 1);
                literal(&mut found, &rest[1..end]);
                used = (end + 1).min(rest.len());
            }
            '\\' | '!' => {
                let next = rest[1..].chars().next();
                if let Some(next) = next {
                    literal(&mut found, next.encode_utf8(&mut [0; 4]));
                    used += next.len_utf8();
                }
            }
            // `_x` は x の幅の空白、`*x` は x で埋める印。
            '_' | '*' => {
                if c == '_' {
                    literal(&mut found, " ");
                }
                used += rest[1..].chars().next().map_or(0, char::len_utf8);
            }
            '[' => {
                let end = rest.find(']').map_or(rest.len(), |end| end + 1);
                let body = rest[1..end].trim_end_matches(']');
                let first = body.chars().next().unwrap_or(' ').to_ascii_lowercase();
                if matches!(first, 'h' | 'm' | 's')
                    && body.chars().all(|c| c.to_ascii_lowercase() == first)
                {
                    found.push(Token::Elapsed(first, body.len()));
                } else if let Some(currency) = body.strip_prefix('$') {
                    literal(&mut found, currency.split('-').next().unwrap_or_default());
                }
                used = end;
            }
            _ if lower.starts_with("general") => {
                found.push(Token::General);
                used = 7;
            }
            _ if rest.starts_with("G/標準") => {
                found.push(Token::General);
                used = "G/標準".len();
            }
            _ if lower.starts_with("am/pm") => {
                found.push(Token::Half("AM", "PM"));
                used = 5;
            }
            _ if lower.starts_with("a/p") => {
                found.push(Token::Half("A", "P"));
                used = 3;
            }
            _ if rest.starts_with("午前/午後") => {
                found.push(Token::Half("午前", "午後"));
                used = "午前/午後".len();
            }
            '0' | '#' | '?' => found.push(Token::Digit(c)),
            '.' => found.push(Token::Point),
            ',' => found.push(Token::Comma),
            '%' => found.push(Token::Percent),
            '@' => found.push(Token::Text),
            '/' => found.push(Token::Slash),
            'E' | 'e' if rest[1..].starts_with(['+', '-']) => {
                found.push(Token::Exponent(rest[1..].starts_with('+')));
                used = 2;
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' | 'a' | 'A' | 'g' | 'G'
            | 'e' | 'E' | 'r' | 'R' => {
                used = run(c);
                found.push(Token::Date(c.to_ascii_lowercase(), used));
            }
            _ => literal(&mut found, &rest[..used]),
        }
        rest = &rest[used..];
    }
    found
}

fn text_section(text: &str, format: &str) -> String {
    let all = sections(format);
    let section = match all.len() {
        4 => all[3],
        _ => match all.last() {
            Some(last) if tokens(last).contains(&Token::Text) => last,
            _ => return text.to_owned(),
        },
    };
    tokens(section)
        .iter()
        .map(|token| match token {
            Token::Literal(literal) => literal.as_str(),
            Token::Text | Token::General => text,
            _ => "",
        })
        .collect()
}

fn number_text(number: f64, format: &str) -> Option<String> {
    if !number.is_finite() {
        return None;
    }
    let mut all = sections(format);
    if all.len() == 4 || (all.len() > 1 && tokens(all[all.len() - 1]).contains(&Token::Text)) {
        all.pop();
    }
    let conditional = all.iter().any(|section| condition(section, number).is_some());
    let (section, signed) = if conditional {
        let found = all.iter().find(|section| condition(section, number) != Some(false))?;
        (*found, true)
    } else {
        match all.len() {
            2 if number < 0. => (all[1], false),
            3.. if number < 0. => (all[1], false),
            3.. if number == 0. => (all[2], false),
            _ => (all[0], true),
        }
    };
    let tokens = tokens(section);
    if tokens.iter().any(|token| matches!(token, Token::Date(..) | Token::Elapsed(..))) {
        return date_text(number, &tokens);
    }
    let size = if signed { number } else { number.abs() };
    if tokens.contains(&Token::General) {
        return Some(
            tokens
                .iter()
                .map(|token| match token {
                    Token::Literal(text) => text.clone(),
                    Token::General => plain(size),
                    Token::Percent => "%".to_owned(),
                    _ => String::new(),
                })
                .collect(),
        );
    }
    Some(if tokens.iter().any(|token| matches!(token, Token::Digit(_))) {
        digits_text(size, &tokens)
    } else {
        // 数字の場所がない形式（`"済"` など）は、文字だけを見せる。
        tokens
            .iter()
            .map(|token| match token {
                Token::Literal(text) => text.clone(),
                Token::Text => plain(size),
                Token::Percent => "%".to_owned(),
                Token::Slash => "/".to_owned(),
                _ => String::new(),
            })
            .collect()
    })
}

/// 15桁の10進数として四捨五入した、整数部と小数部の数字。
fn rounded(size: f64, places: usize) -> (String, String) {
    if size == 0. {
        return ("0".to_owned(), "0".repeat(places));
    }
    let text = format!("{size:.14e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let mut digits: Vec<u8> =
        mantissa.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
    // `digits[0]` の位は 10^exponent。先頭に0を足して、繰り上がりの場所を作る。
    let mut whole = exponent + 1;
    if whole < 1 {
        let zeros = (1 - whole) as usize;
        digits.splice(0..0, std::iter::repeat_n(0, zeros.min(400)));
        whole = 1;
    }
    digits.insert(0, 0);
    whole += 1;
    let keep = whole as usize + places;
    if digits.len() > keep {
        let up = digits[keep] >= 5;
        digits.truncate(keep);
        if up {
            for digit in digits.iter_mut().rev() {
                *digit += 1;
                if *digit < 10 {
                    break;
                }
                *digit = 0;
            }
        }
    }
    digits.resize(keep, 0);
    let text: String = digits.iter().map(|digit| char::from(b'0' + digit)).collect();
    let (whole, fraction) = text.split_at(whole as usize);
    let whole = whole.trim_start_matches('0');
    (if whole.is_empty() { "0" } else { whole }.to_owned(), fraction.to_owned())
}

fn digits_text(number: f64, tokens: &[Token]) -> String {
    let is_digit = |token: &Token| matches!(token, Token::Digit(_));
    if tokens.contains(&Token::Slash) && tokens.iter().filter(|t| is_digit(t)).count() > 1 {
        return fraction_text(number, tokens);
    }
    let last_digit = tokens.iter().rposition(is_digit).unwrap_or(0);
    let exponent = tokens.iter().position(|token| matches!(token, Token::Exponent(_)));
    let body = exponent.unwrap_or(tokens.len());
    let point = tokens[..body].iter().position(|token| *token == Token::Point);
    let whole_end = point.unwrap_or(body);
    let whole_places = tokens[..whole_end].iter().filter(|t| is_digit(t)).count();
    let places = tokens[whole_end..body].iter().filter(|t| is_digit(t)).count();
    // 最後の数字の後ろの「,」は、1つにつき千分の1にする。
    let body_last = tokens[..body].iter().rposition(is_digit).unwrap_or(0);
    let scale = tokens[body_last..body].iter().filter(|t| **t == Token::Comma).count();
    let first_digit = tokens.iter().position(is_digit).unwrap_or(0);
    let grouped = tokens[first_digit..whole_end.min(last_digit.max(first_digit))]
        .iter()
        .enumerate()
        .any(|(at, token)| {
            *token == Token::Comma && tokens[first_digit + at..whole_end].iter().any(is_digit)
        });
    let percents = tokens.iter().filter(|token| **token == Token::Percent).count();
    let mut size = number.abs() * 100f64.powi(percents as i32) / 1000f64.powi(scale as i32);
    let mut power = 0i32;
    if exponent.is_some() && size > 0. {
        let step = whole_places.max(1) as i32;
        power = size.log10().floor() as i32;
        power = if step > 1 { power.div_euclid(step) * step } else { power };
        // 丸めて桁が上がったら、指数を直す。
        for _ in 0..2 {
            let (whole, _) = rounded(size / 10f64.powi(power), places);
            if whole.len() as i32 > step {
                power += step;
            } else if whole == "0" {
                power -= step;
            }
        }
        size /= 10f64.powi(power);
    }
    let (whole, fraction) = rounded(size, places);
    let zero = whole == "0" && fraction.bytes().all(|b| b == b'0');
    let whole = if whole == "0" { "" } else { &whole };
    let mut out = String::new();
    if number < 0. && !zero {
        out.push('-');
    }
    let digits: Vec<char> = whole.chars().collect();
    let group = |out: &mut String, left: usize| {
        if grouped && left > 0 && left.is_multiple_of(3) {
            out.push(',');
        }
    };
    let mut seen = 0;
    let mut started = false;
    let mut fraction_at = 0;
    let fraction_used = fraction.trim_end_matches('0').len();
    for (at, token) in tokens.iter().enumerate() {
        match token {
            Token::Digit(kind) if at < whole_end => {
                let place = whole_places - seen;
                if seen == 0 {
                    // 場所より多い桁は、最初の場所でまとめて書く。
                    for (index, digit) in
                        digits.iter().take(digits.len().saturating_sub(whole_places)).enumerate()
                    {
                        out.push(*digit);
                        started = true;
                        group(&mut out, digits.len() - index - 1);
                    }
                }
                seen += 1;
                let digit = digits.len().checked_sub(place).map(|index| digits[index]);
                match (digit, kind) {
                    (Some(digit), _) => {
                        out.push(digit);
                        started = true;
                    }
                    (None, '0') => {
                        out.push('0');
                        started = true;
                    }
                    (None, '?') => out.push(' '),
                    _ => {}
                }
                if started {
                    group(&mut out, place - 1);
                }
            }
            Token::Digit(kind) if at < body => {
                let digit = &fraction[fraction_at..=fraction_at];
                if fraction_at < fraction_used || *kind == '0' {
                    out.push_str(digit);
                } else if *kind == '?' {
                    out.push(' ');
                }
                fraction_at += 1;
            }
            Token::Digit(_) => {
                let first = tokens[body..].iter().position(is_digit).map(|first| first + body);
                if first == Some(at) {
                    let width = tokens[body..].iter().filter(|t| is_digit(t)).count();
                    out.push_str(&format!("{:0width$}", power.abs()));
                }
            }
            Token::Point => out.push('.'),
            Token::Percent => out.push('%'),
            Token::Exponent(plus) => {
                out.push('E');
                if power < 0 {
                    out.push('-');
                } else if *plus {
                    out.push('+');
                }
            }
            Token::Literal(text) => out.push_str(text),
            Token::Slash => out.push('/'),
            _ => {}
        }
    }
    out
}

/// `# ?/?` や `0/16` の形の分数。
fn fraction_text(number: f64, tokens: &[Token]) -> String {
    let slash = tokens.iter().position(|token| *token == Token::Slash).unwrap_or(0);
    let is_digit = |token: &Token| matches!(token, Token::Digit(_));
    let has_whole = tokens[..slash]
        .windows(2)
        .any(|pair| is_digit(&pair[0]) && matches!(&pair[1], Token::Literal(_)));
    let after = &tokens[slash + 1..];
    let fixed: String = after
        .iter()
        .map_while(|token| match token {
            Token::Literal(text) => Some(text.trim().to_owned()),
            Token::Digit('0') => Some("0".to_owned()),
            _ => None,
        })
        .collect();
    let size = number.abs();
    let whole = if has_whole { size.floor() } else { 0. };
    let part = size - whole;
    let (top, bottom) = match fixed.parse::<u32>().ok().filter(|bottom| *bottom > 0) {
        Some(bottom) => ((part * f64::from(bottom)).round(), bottom),
        None => {
            let limit = 10u32.pow(after.iter().filter(|t| is_digit(t)).count().clamp(1, 4) as u32);
            let mut best = (part.round(), 1);
            for bottom in 1..limit {
                let top = (part * f64::from(bottom)).round();
                let error = (part - top / f64::from(bottom)).abs();
                if error + 1e-12 < (part - best.0 / f64::from(best.1)).abs() {
                    best = (top, bottom);
                }
            }
            best
        }
    };
    let (whole, top) =
        if has_whole && top >= f64::from(bottom) { (whole + 1., 0.) } else { (whole, top) };
    let sign = if number < 0. && whole + top > 0. { "-" } else { "" };
    match (has_whole, top == 0.) {
        (true, true) => format!("{sign}{whole}"),
        (true, false) if whole == 0. => format!("{sign}{top}/{bottom}"),
        (true, false) => format!("{sign}{whole} {top}/{bottom}"),
        (false, _) => format!("{sign}{top}/{bottom}"),
    }
}

const WEEK: [&str; 7] = ["日", "月", "火", "水", "木", "金", "土"];
const WEEK_ENGLISH: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn date_text(number: f64, tokens: &[Token]) -> Option<String> {
    let elapsed = tokens.iter().any(|token| matches!(token, Token::Elapsed(..)));
    if !(0. ..2_958_466.).contains(&number) && !(elapsed && number.is_finite()) {
        return None;
    }
    // `ss.00` の小数の桁数。
    let places = tokens
        .windows(2)
        .position(|pair| pair[0] == Token::Point && matches!(pair[1], Token::Digit('0')))
        .map_or(0, |at| {
            tokens[at + 1..].iter().take_while(|t| matches!(t, Token::Digit('0'))).count()
        })
        .min(3);
    let unit = 10i64.pow(places as u32);
    let total = (number.abs() * 86_400. * unit as f64).round() as i64;
    let (ticks, day) = (total % (86_400 * unit), total / (86_400 * unit));
    let clock = ticks / unit;
    let (year, month, date) = date::from_serial(day);
    let half = tokens.iter().any(|token| matches!(token, Token::Half(..)));
    let hour = clock / 3600;
    let mut out = String::new();
    if number < 0. {
        out.push('-');
    }
    let two = |number: i64, count: usize| {
        if count >= 2 { format!("{number:02}") } else { number.to_string() }
    };
    for (at, token) in tokens.iter().enumerate() {
        // `m` は、時の後ろか秒の前にあれば「分」。
        let minutes = || {
            let clock = |token: &Token| match token {
                Token::Date(c, _) | Token::Elapsed(c, _) => Some(*c),
                _ => None,
            };
            tokens[..at].iter().rev().find_map(clock) == Some('h')
                || tokens[at + 1..].iter().find_map(clock) == Some('s')
        };
        match token {
            Token::Literal(text) => out.push_str(text),
            Token::Date('y', count) if *count <= 2 => out.push_str(&two(year % 100, 2)),
            Token::Date('y', _) => out.push_str(&format!("{year:04}")),
            Token::Date('m', count) if *count <= 2 && minutes() => {
                out.push_str(&two(clock / 60 % 60, *count));
            }
            Token::Date('m', 3) => out.push_str(&MONTHS[month as usize - 1][..3]),
            Token::Date('m', 4) => out.push_str(MONTHS[month as usize - 1]),
            Token::Date('m', 5) => out.push_str(&MONTHS[month as usize - 1][..1]),
            Token::Date('m', count) => out.push_str(&two(month, *count)),
            Token::Date('d', count) if *count <= 2 => out.push_str(&two(date, *count)),
            Token::Date('d', 3) => out.push_str(&WEEK_ENGLISH[week(day)][..3]),
            Token::Date('d', _) => out.push_str(WEEK_ENGLISH[week(day)]),
            Token::Date('a', count) if *count >= 3 => {
                out.push_str(WEEK[week(day)]);
                if *count >= 4 {
                    out.push_str("曜日");
                }
            }
            Token::Date('h', count) => {
                let hour = if half { (hour + 11) % 12 + 1 } else { hour };
                out.push_str(&two(hour, *count));
            }
            Token::Date('s', count) => out.push_str(&two(clock % 60, *count)),
            Token::Date(kind @ ('g' | 'e' | 'r'), count) => {
                let era = date::era(day);
                match (kind, era) {
                    ('g', Some((_, letter, _))) if *count == 1 => out.push(letter),
                    ('g', Some((name, _, _))) if *count == 2 => out.extend(name.chars().take(1)),
                    ('g', Some((name, _, _))) => out.push_str(name),
                    ('g', None) => {}
                    ('r', Some((name, _, of_era))) => {
                        if *count >= 2 {
                            out.push_str(name);
                        }
                        out.push_str(&two(of_era, 2));
                    }
                    (_, Some((_, _, of_era))) => out.push_str(&two(of_era, *count)),
                    (_, None) => out.push_str(&year.to_string()),
                }
            }
            Token::Date(c, count) => out.extend(std::iter::repeat_n(*c, *count)),
            Token::Elapsed(kind, count) => {
                let whole = total / unit;
                let number = match kind {
                    'h' => whole / 3600,
                    'm' => whole / 60,
                    _ => whole,
                };
                out.push_str(&two(number, *count));
            }
            Token::Half(before, after) => out.push_str(if hour < 12 { before } else { after }),
            Token::Point if places > 0 => {
                out.push('.');
                out.push_str(&format!("{:0places$}", ticks % unit));
            }
            Token::Point => out.push('.'),
            Token::Comma => out.push(','),
            Token::Slash => out.push('/'),
            Token::Percent => out.push('%'),
            _ => {}
        }
    }
    Some(out)
}

/// Excel の数え方での曜日。0が日曜日。
fn week(day: i64) -> usize {
    (day + 6).rem_euclid(7) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        for (number, format, wanted) in [
            (1234.5, "#,##0", "1,235"),
            (1234567.0, "#,##0", "1,234,567"),
            (12.0, "#,##0", "12"),
            (0.0, "#,##0.00", "0.00"),
            (0.5, "#.##", ".5"),
            (1.005, "0.00", "1.01"),
            (-1.5, "0", "-2"),
            (-0.001, "0.00", "0.00"),
            (0.125, "0.0%", "12.5%"),
            (7.0, "000", "007"),
            (-5.0, "#,##0;[Red](#,##0)", "(5)"),
            (-5.0, "#,##0;[Red]-#,##0", "-5"),
            (0.0, "0;-0;\"なし\"", "なし"),
            (1234.0, "\"¥\"#,##0", "¥1,234"),
            (1234.0, "[$¥-411]#,##0", "¥1,234"),
            (1234.0, "#,##0\"円\"", "1,234円"),
            (1_500_000.0, "#,##0,", "1,500"),
            (12345.0, "0.00E+00", "1.23E+04"),
            (0.00012, "0.0E+00", "1.2E-04"),
            (9.999, "0.00E+00", "1.00E+01"),
            (1.25, "# ?/?", "1 1/4"),
            (150.0, "[>=100]\"多\";\"少\"", "多"),
            (5.0, "[>=100]\"多\";\"少\"", "少"),
            (3.0, "_(* #,##0_);_(* (#,##0)", " 3 "),
            (1234.0, "000-0000", "000-1234"),
            (1e15, "0", "1000000000000000"),
        ] {
            assert_eq!(display(&Value::Number(number), Some(format)), wanted, "{number} {format}");
        }
        for (number, wanted) in [(0.1, "0.1"), (1e-8, "0.00000001"), (1e300, "1E+300"), (-0., "0")]
        {
            assert_eq!(plain(number), wanted);
        }
    }

    #[test]
    fn dates() {
        // 2026-12-28 は月曜日。
        let day = date::serial(2026, 12, 28).unwrap() as f64;
        for (number, format, wanted) in [
            (day, "yyyy/m/d", "2026/12/28"),
            (day, "yy-mm-dd", "26-12-28"),
            (day, "ggge\"年\"m\"月\"d\"日\"(aaa)", "令和8年12月28日(月)"),
            (day, "gee.mm.dd aaaa", "R08.12.28 月曜日"),
            (day, "d-mmm-yy dddd", "28-Dec-26 Monday"),
            (day + 0.75, "yyyy/m/d h:mm", "2026/12/28 18:00"),
            (0.5 + 5. / 1440., "h:mm:ss AM/PM", "12:05:00 PM"),
            (1.5, "[h]:mm", "36:00"),
            (0.25 / 86_400., "mm:ss.00", "00:00.25"),
            (day, "[$-411]yyyy/m/d", "2026/12/28"),
            (-1., "yyyy/m/d", "########"),
            (60., "yyyy/m/d", "1900/2/29"),
            (1., "yyyy/m/d", "1900/1/1"),
        ] {
            assert_eq!(display(&Value::Number(number), Some(format)), wanted, "{number} {format}");
        }
        assert!(is_date("yyyy/m/d") && is_date("[h]:mm") && !is_date("#,##0\"day\";[Red]0"));
    }

    #[test]
    fn text() {
        let shown = |text: &str, format| display(&Value::Text(text.into()), Some(format));
        assert_eq!(shown("山田", "@\" 様\""), "山田 様");
        assert_eq!(shown("山田", "0.00"), "山田");
        assert_eq!(shown("山田", "0;0;0;\"[\"@\"]\""), "[山田]");
        assert_eq!(display(&Value::Bool(true), Some("0")), "TRUE");
    }
}
