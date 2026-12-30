//! 日付と、Excel の通し番号（1900年方式）の変換。

/// 読み取った日付。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub serial: f64,
    pub format: &'static str,
}

/// 1970-01-01 からの日数（先発グレゴリオ暦）。
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// 1899-12-30。
const ORIGIN: i64 = -25_569;

/// 存在する日付だけを、Excel の通し番号にする。範囲は 1900〜9999 年。
pub fn serial(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1900..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let number = days(year, month, day);
    if civil(number) != (year, month, day) {
        return None;
    }
    let serial = number - ORIGIN;
    // Excel は 1900-02-29 があるものとして数えるため、それより前は1つずれる。
    Some(if serial < 61 { serial - 1 } else { serial })
}

/// 通し番号の日付の、年・月・日。
pub fn parts(serial: f64) -> Option<(i32, u32, u32)> {
    let whole = serial.floor();
    if !(1. ..2_958_466.).contains(&whole) {
        return None;
    }
    let whole = whole as i64;
    // Excel にだけある 1900-02-29。
    if whole == 60 {
        return Some((1900, 2, 29));
    }
    let (year, month, day) = civil(whole + i64::from(whole < 60) + ORIGIN);
    Some((year as i32, month as u32, day as u32))
}

/// 「2026-12-28」「2026-12-28T09:30:00」「09:30:00」の形を、通し番号にする。
pub fn parse_iso(text: &str) -> Option<f64> {
    let text = text.trim_end_matches('Z');
    let (day, clock) = match text.split_once('T') {
        Some((day, clock)) => (Some(day), Some(clock)),
        None if text.contains(':') => (None, Some(text)),
        None => (Some(text), None),
    };
    let day = match day {
        Some(day) => {
            let mut parts = day.splitn(3, '-').map(|part| part.parse::<i64>().ok());
            serial(parts.next()??, parts.next()??, parts.next()??)? as f64
        }
        None => 0.,
    };
    let clock = match clock {
        Some(clock) => {
            let mut parts = clock.splitn(3, ':').map(|part| part.parse::<f64>().ok());
            let (hour, minute) = (parts.next()??, parts.next()??);
            let second = parts.next().unwrap_or(Some(0.))?;
            (hour * 3600. + minute * 60. + second) / 86_400.
        }
        None => 0.,
    };
    Some(day + clock)
}

/// 通し番号を、年・月・日にする。Excel にだけある 1900-02-29 も返す。
pub(crate) fn from_serial(serial: i64) -> (i64, i64, i64) {
    match serial {
        0 => (1900, 1, 0),
        60 => (1900, 2, 29),
        1..60 => civil(serial + 1 + ORIGIN),
        _ => civil(serial + ORIGIN),
    }
}

/// 通し番号の日の、元号・その頭文字・元号での年。
pub(crate) fn era(serial: i64) -> Option<(&'static str, char, i64)> {
    let start = |name| match name {
        "令和" => (2019, 5, 1),
        "平成" => (1989, 1, 8),
        "昭和" => (1926, 12, 25),
        "大正" => (1912, 7, 30),
        _ => (1868, 1, 25),
    };
    let day = from_serial(serial);
    let (name, letter, before) = ERAS.iter().find(|(name, ..)| day >= start(*name))?;
    Some((name, *letter, day.0 - before))
}

pub fn this_year() -> i64 {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |passed| passed.as_secs() as i64);
    // 年が変わる境目でも、日本の年にする。
    civil((seconds + 9 * 3600).div_euclid(86_400)).0
}

/// 元号と、その元年の前の年。
const ERAS: [(&str, char, i64); 5] = [
    ("令和", 'R', 2018),
    ("平成", 'H', 1988),
    ("昭和", 'S', 1925),
    ("大正", 'T', 1911),
    ("明治", 'M', 1867),
];

/// 「2026/12/28」「2026-12-28」「2026年12月28日」「12/28」「令和8年12月28日」「R8.12.28」と、
/// それに続く時刻、または時刻だけを読む。
pub fn parse(text: &str, this_year: i64) -> Option<Found> {
    let text = text.trim();
    if let Some(part) = time(text) {
        return Some(Found { serial: part, format: "h:mm" });
    }
    let (day, clock) = match text.split_once(' ') {
        Some((day, clock)) => (day, Some(time(clock.trim())?)),
        None => (text, None),
    };
    let serial = whole_day(day, this_year)? as f64;
    Some(match clock {
        Some(part) => Found { serial: serial + part, format: "yyyy/mm/dd h:mm" },
        None => Found { serial, format: "yyyy/mm/dd" },
    })
}

fn whole_day(text: &str, this_year: i64) -> Option<i64> {
    let era = ERAS.iter().find_map(|(name, letter, before)| {
        let rest = text
            .strip_prefix(name)
            .or_else(|| text.strip_prefix(*letter))
            .or_else(|| text.strip_prefix(letter.to_ascii_lowercase()))?;
        Some((rest.replacen("元年", "1年", 1), *before))
    });
    let (body, before) = match era {
        Some((rest, before)) => (rest, Some(before)),
        None => (text.to_owned(), None),
    };
    let (body, separator) = if let Some(body) = body.strip_suffix('日') {
        (body.replace(['年', '月'], "/"), '/')
    } else {
        let separator = if before.is_some() { ['/', '-', '.'].as_slice() } else { &['/', '-'] };
        let found = body.chars().find(|c| separator.contains(c))?;
        (body, found)
    };
    let parts: Vec<i64> = body.split(separator).map(number).collect::<Option<_>>()?;
    match (parts.as_slice(), before) {
        ([year, month, day], Some(before)) if *year >= 1 => serial(before + year, *month, *day),
        // 「26/12/28」のような2桁の年は、読み違えるので日付にしない。
        ([year, month, day], None) => serial(*year, *month, *day),
        ([month, day], None) => serial(this_year, *month, *day),
        _ => None,
    }
}

fn time(text: &str) -> Option<f64> {
    let parts: Vec<i64> = text.split(':').map(number).collect::<Option<_>>()?;
    let (hour, minute, second) = match parts.as_slice() {
        [hour, minute] => (*hour, *minute, 0),
        [hour, minute, second] => (*hour, *minute, *second),
        _ => return None,
    };
    (hour < 24 && minute < 60 && second < 60)
        .then(|| (hour * 3600 + minute * 60 + second) as f64 / 86_400.)
}

fn number(text: &str) -> Option<i64> {
    let valid = (1..=4).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    valid.then(|| text.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Option<f64> {
        parse(text, 2026).map(|found| found.serial)
    }

    #[test]
    fn serials_match_excel() {
        assert_eq!(serial(1900, 1, 1), Some(1));
        assert_eq!(serial(1900, 2, 28), Some(59));
        assert_eq!(serial(1900, 3, 1), Some(61));
        assert_eq!(serial(2000, 2, 29), Some(36585));
        assert_eq!(serial(2026, 12, 28), Some(46384));
        assert_eq!(serial(9999, 12, 31), Some(2958465));
        for (y, m, d) in [(2026, 2, 29), (2026, 13, 1), (2026, 4, 31), (1899, 1, 1)] {
            assert_eq!(serial(y, m, d), None);
        }
    }

    #[test]
    fn every_day_survives_the_round_trip() {
        for number in days(1900, 1, 1)..=days(2400, 1, 1) {
            let (y, m, d) = civil(number);
            assert_eq!(days(y, m, d), number);
        }
    }

    #[test]
    fn many_ways_to_write_one_day() {
        for text in [
            "2026/12/28",
            "2026-12-28",
            "2026年12月28日",
            "12/28",
            "12月28日",
            "令和8年12月28日",
            "R8.12.28",
            "r8/12/28",
        ] {
            assert_eq!(day(text), Some(46384.), "{text}");
        }
        assert_eq!(day("令和元年5月1日"), serial(2019, 5, 1).map(|n| n as f64));
        assert_eq!(day("2026/12/28 12:00"), Some(46384.5));
        assert_eq!(day("6:00"), Some(0.25));
    }

    #[test]
    fn iso_dates() {
        assert_eq!(parse_iso("2026-12-28"), serial(2026, 12, 28).map(|day| day as f64));
        assert_eq!(parse_iso("1900-01-01T12:00:00Z"), Some(1.5));
        assert_eq!(parse_iso("06:00"), Some(0.25));
        assert_eq!((parse_iso("x"), parse_iso("2026-13-01")), (None, None));
    }

    #[test]
    fn unclear_text_is_not_a_date() {
        for text in ["26/12/28", "2026/12", "1.5", "25:00", "2026/12/28 x", "", "R", "/", "1-2-3-4"]
        {
            assert_eq!(day(text), None, "{text}");
        }
    }
}
