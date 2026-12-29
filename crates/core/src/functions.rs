//! 使える関数の一覧・名前の候補と、計算エンジンに補う日本語向け関数。

use std::sync::Arc;

use formualizer::common::{ExcelError, ExcelErrorKind, LiteralValue};
use formualizer::workbook::CustomFnOptions;
use formualizer::{Workbook, builtin_catalog};

use crate::book::Result;
use crate::date;
use crate::format;
use crate::value::Value;

/// 計算エンジンに自前で登録して補う関数。
const EXTRA_NAMES: [&str; 4] = ["JIS", "LENB", "PHONETIC", "TEXT"];

/// 計算エンジンに名前はあるが、`SUM` などを渡すふつうの使い方で計算できない関数。
const BROKEN_NAMES: [&str; 2] = ["GROUPBY", "PIVOTBY"];

/// 打ち始めの文字に合う関数の名前。前から一致するものだけを、名前の順で返す。
pub fn starting_with(prefix: &str, limit: usize) -> Vec<&'static str> {
    let prefix = prefix.to_ascii_uppercase();
    let mut found: Vec<_> = names().filter(|name| name.starts_with(&prefix)).collect();
    found.sort_unstable();
    found.dedup();
    found.truncate(limit);
    found
}

/// 使える関数すべて。順番は決まっていない。
pub fn usable() -> impl Iterator<Item = &'static str> {
    names()
}

/// Excel にある関数。
pub fn excel_names() -> impl Iterator<Item = &'static str> {
    crate::arguments::names()
}

pub fn exists(name: &str) -> bool {
    names().any(|known| known.eq_ignore_ascii_case(name))
}

/// 打ち間違いと思われる名前に、最も近い関数。
pub fn similar(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_uppercase();
    let allowed = if name.len() <= 4 { 1 } else { 2 };
    names()
        .map(|known| (distance(&name, known), known))
        .filter(|(far, _)| *far <= allowed)
        .min()
        .map(|(_, known)| known)
}

fn names() -> impl Iterator<Item = &'static str> {
    builtin_catalog()
        .iter()
        .flat_map(|f| std::iter::once(f.name).chain(f.aliases.iter().copied()))
        .filter(|name| !BROKEN_NAMES.contains(name))
        .chain(EXTRA_NAMES)
}

/// 計算エンジンにない（または日本語の仕様に足りない）関数を登録する。
pub(crate) fn register(engine: &mut Workbook) -> Result<()> {
    let single = CustomFnOptions {
        min_args: 1,
        max_args: Some(1),
        allow_override_builtin: true,
        ..Default::default()
    };
    let pair = CustomFnOptions {
        min_args: 2,
        max_args: Some(2),
        allow_override_builtin: true,
        ..Default::default()
    };
    engine.register_custom_function("LENB", single.clone(), Arc::new(eval_lenb))?;
    engine.register_custom_function("TEXT", pair, Arc::new(eval_text))?;
    engine.register_custom_function("JIS", single.clone(), Arc::new(eval_jis))?;
    engine.register_custom_function("PHONETIC", single, Arc::new(eval_phonetic))?;
    Ok(())
}

/// 日本語版 Excel と同じく、半角を1・全角を2としてバイト数を数える。
fn eval_lenb(args: &[LiteralValue]) -> std::result::Result<LiteralValue, ExcelError> {
    map_scalar_or_array(&args[0], |value| match value {
        LiteralValue::Error(error) => Ok(LiteralValue::Error(error.clone())),
        other => Ok(LiteralValue::Number(lenb_bytes(&to_excel_text(other)) as f64)),
    })
}

/// `format.rs` を使って値を書式化する。曜日（aaa・aaaa）と和暦（ggge など）にも対応する。
fn eval_text(args: &[LiteralValue]) -> std::result::Result<LiteralValue, ExcelError> {
    let format_arg = scalar_top_left(&args[1]);
    if let LiteralValue::Error(error) = format_arg {
        return Ok(LiteralValue::Error(error.clone()));
    }
    let format_text = to_excel_text(format_arg);
    map_scalar_or_array(&args[0], |value| format_for_text(value, &format_text))
}

fn format_for_text(
    arg: &LiteralValue,
    format_text: &str,
) -> std::result::Result<LiteralValue, ExcelError> {
    if let LiteralValue::Error(error) = arg {
        return Ok(LiteralValue::Error(error.clone()));
    }
    let value = match arg {
        // 空セルは数値 0 として書式化する（Excel の TEXT(A1, "0.00") = "0.00"）。
        LiteralValue::Empty | LiteralValue::Pending => Value::Number(0.0),
        LiteralValue::Text(text) => parse_text_for_format(text, format_text),
        other => Value::from(other.clone()),
    };
    match format::display_strict(&value, Some(format_text)) {
        Some(text) => Ok(LiteralValue::Text(text)),
        None => Ok(LiteralValue::Error(ExcelError::new(ExcelErrorKind::Value))),
    }
}

fn parse_text_for_format(text: &str, format_text: &str) -> Value {
    if format_text == "@" {
        return Value::Text(text.to_owned());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Value::Text(text.to_owned());
    }
    if let Ok(number) = trimmed.parse::<f64>()
        && number.is_finite()
    {
        return Value::Number(number);
    }
    if let Some(serial) = date::parse(trimmed, date::this_year())
        .map(|found| found.serial)
        .or_else(|| date::parse_iso(trimmed))
    {
        return Value::Number(serial);
    }
    Value::Text(text.to_owned())
}

/// 半角の英数・記号・カタカナを全角に変換する（濁点・半濁点は1文字に結合する）。
fn eval_jis(args: &[LiteralValue]) -> std::result::Result<LiteralValue, ExcelError> {
    map_scalar_or_array(&args[0], |value| match value {
        LiteralValue::Error(error) => Ok(LiteralValue::Error(error.clone())),
        other => Ok(LiteralValue::Text(to_fullwidth(&to_excel_text(other)))),
    })
}

/// ふりがなを取り出す。ふりがな情報を持たないため、Excel と同じく文字列は元のまま返し、
/// 空・数値・真偽値は空文字、範囲は左上のセルだけを見る。
fn eval_phonetic(args: &[LiteralValue]) -> std::result::Result<LiteralValue, ExcelError> {
    match scalar_top_left(&args[0]) {
        LiteralValue::Error(error) => Ok(LiteralValue::Error(error.clone())),
        LiteralValue::Text(text) => Ok(LiteralValue::Text(text.clone())),
        _ => Ok(LiteralValue::Text(String::new())),
    }
}

fn scalar_top_left(value: &LiteralValue) -> &LiteralValue {
    let mut current = value;
    while let LiteralValue::Array(rows) = current {
        match rows.first().and_then(|row| row.first()) {
            Some(first) => current = first,
            None => return &LiteralValue::Empty,
        }
    }
    current
}

fn map_scalar_or_array(
    value: &LiteralValue,
    mut apply: impl FnMut(&LiteralValue) -> std::result::Result<LiteralValue, ExcelError>,
) -> std::result::Result<LiteralValue, ExcelError> {
    let LiteralValue::Array(rows) = value else {
        return apply(value);
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut out_row = Vec::with_capacity(row.len());
        for cell in row {
            out_row.push(apply(cell)?);
        }
        out.push(out_row);
    }
    Ok(LiteralValue::Array(out))
}

fn to_excel_text(value: &LiteralValue) -> String {
    match value {
        LiteralValue::Empty | LiteralValue::Pending => String::new(),
        LiteralValue::Text(text) => text.clone(),
        LiteralValue::Int(number) => number.to_string(),
        LiteralValue::Number(number) => format::plain(*number),
        LiteralValue::Boolean(on) => (if *on { "TRUE" } else { "FALSE" }).to_owned(),
        LiteralValue::Error(error) => error.to_string(),
        other => match Value::from(other.clone()) {
            Value::Number(number) => format::plain(number),
            value => value.to_string(),
        },
    }
}

/// 日本語版 Excel（DBCS / CP932）と同じく、半角 ASCII と半角カタカナを 1、それ以外を 2 と数える。
fn lenb_bytes(text: &str) -> usize {
    text.chars()
        .map(|c| if c.is_ascii() || ('\u{FF61}'..='\u{FF9F}').contains(&c) { 1 } else { 2 })
        .sum()
}

/// 半角カタカナ・句読点（U+FF61..=U+FF9F）の単独変換表。
const HALFWIDTH_KANA: [char; 63] = [
    '。', '「', '」', '、', '・', 'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー',
    'ア', 'イ', 'ウ', 'エ', 'オ', 'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ',
    'チ', 'ツ', 'テ', 'ト', 'ナ', 'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ',
    'ム', 'メ', 'モ', 'ヤ', 'ユ', 'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン', '゛', '゜',
];

fn combine_dakuten(base: char) -> Option<char> {
    Some(match base {
        'ｳ' => 'ヴ',
        'ｶ' => 'ガ',
        'ｷ' => 'ギ',
        'ｸ' => 'グ',
        'ｹ' => 'ゲ',
        'ｺ' => 'ゴ',
        'ｻ' => 'ザ',
        'ｼ' => 'ジ',
        'ｽ' => 'ズ',
        'ｾ' => 'ゼ',
        'ｿ' => 'ゾ',
        'ﾀ' => 'ダ',
        'ﾁ' => 'ヂ',
        'ﾂ' => 'ヅ',
        'ﾃ' => 'デ',
        'ﾄ' => 'ド',
        'ﾊ' => 'バ',
        'ﾋ' => 'ビ',
        'ﾌ' => 'ブ',
        'ﾍ' => 'ベ',
        'ﾎ' => 'ボ',
        'ﾜ' => 'ヷ',
        'ｦ' => 'ヺ',
        _ => return None,
    })
}

fn combine_handakuten(base: char) -> Option<char> {
    Some(match base {
        'ﾊ' => 'パ',
        'ﾋ' => 'ピ',
        'ﾌ' => 'プ',
        'ﾍ' => 'ペ',
        'ﾎ' => 'ポ',
        _ => return None,
    })
}

fn to_fullwidth(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' => out.push('\u{3000}'),
            '!'..='~' => {
                if let Some(full) = char::from_u32(c as u32 + 0xFEE0) {
                    out.push(full);
                }
            }
            '\u{00A5}' => out.push('￥'),
            '\u{FF61}'..='\u{FF9F}' => {
                let combined = match chars.peek().copied() {
                    Some('\u{FF9E}') => combine_dakuten(c),
                    Some('\u{FF9F}') => combine_handakuten(c),
                    _ => None,
                };
                if let Some(merged) = combined {
                    chars.next();
                    out.push(merged);
                } else {
                    out.push(HALFWIDTH_KANA[(c as u32 - 0xFF61) as usize]);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// 挿入・削除・置き換え・隣どうしの入れ替えを1回と数えた隔たり。
fn distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len().abs_diff(b.len()) > 2 {
        return usize::MAX;
    }
    let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in table.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in table[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let change = usize::from(a[i - 1] != b[j - 1]);
            let mut best =
                (table[i - 1][j] + 1).min(table[i][j - 1] + 1).min(table[i - 1][j - 1] + change);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(table[i - 2][j - 2] + 1);
            }
            table[i][j] = best;
        }
    }
    table[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::Pos;
    use crate::book::Book;
    use crate::value::ErrorKind;

    fn eval(formula: &str) -> Value {
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), formula).unwrap();
        book.value(0, Pos::new(1, 1))
    }

    #[test]
    fn finds_functions() {
        assert!(exists("sum") && exists("VLOOKUP") && !exists("SUMM"));
        assert!(exists("LENB") && exists("TEXT") && exists("JIS") && exists("PHONETIC"));
        assert!(starting_with("xlo", 5).contains(&"XLOOKUP"));
        assert!(starting_with("PHO", 5).contains(&"PHONETIC"));
        assert!(starting_with("JI", 5).contains(&"JIS"));
        assert_eq!(starting_with("", 3).len(), 3);
        assert_eq!(similar("SUMM"), Some("SUM"));
        assert_eq!(similar("VLOKUP"), Some("VLOOKUP"));
        assert_eq!(similar("PHONETC"), Some("PHONETIC"));
        assert_eq!(similar("りんご"), None);
    }

    #[test]
    fn lenb_matches_japanese_excel_spec() {
        // 期待値は日本語版 Excel（DBCS: 半角=1, 全角=2）の仕様から直接書く。
        for (formula, expected) in [
            ("=LENB(\"\")", 0.0),
            ("=LENB(\"ABC123\")", 6.0),
            ("=LENB(\"あいう\")", 6.0),
            ("=LENB(\"漢字\")", 4.0),
            ("=LENB(\"ＡＢＣ\")", 6.0),
            ("=LENB(\"　\")", 2.0),
            ("=LENB(\" \")", 1.0),
            ("=LENB(\"ｱｲｳｴｵ\")", 5.0),
            ("=LENB(\"アイウエオ\")", 10.0),
            // 半角濁点は2文字なので2バイト、全角「ガ」は1文字で2バイト。
            ("=LENB(\"ｶﾞ\")", 2.0),
            ("=LENB(\"ガ\")", 2.0),
            ("=LENB(\"日本語ABCｱｲ\")", 11.0),
            ("=LENB(12345)", 5.0),
            ("=LENB(TRUE)", 4.0),
            ("=LENB(FALSE)", 5.0),
        ] {
            assert_eq!(eval(formula), Value::Number(expected), "{formula}");
        }
        // 空セル参照とエラー伝播。
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 2), "=LENB(A1)").unwrap();
        assert_eq!(book.value(0, Pos::new(1, 2)), Value::Number(0.0));
        book.type_text(0, Pos::new(1, 1), "=1/0").unwrap();
        assert_eq!(book.value(0, Pos::new(1, 2)), Value::Error(ErrorKind::Div));
    }

    #[test]
    fn text_formats_japanese_weekdays_and_eras() {
        // 2026/12/28 は令和8年12月28日（月曜日）。
        let dec28 = date::serial(2026, 12, 28).unwrap();
        for (formula, expected) in [
            (format!("=TEXT({dec28}, \"aaa\")"), "月"),
            (format!("=TEXT({dec28}, \"aaaa\")"), "月曜日"),
            (format!("=TEXT({}, \"aaa\")", dec28 - 1), "日"),
            (format!("=TEXT({}, \"aaaa\")", dec28 + 1), "火曜日"),
            (format!("=TEXT({}, \"aaa\")", dec28 + 2), "水"),
            (format!("=TEXT({}, \"aaa\")", dec28 + 3), "木"),
            (format!("=TEXT({}, \"aaa\")", dec28 + 4), "金"),
            (format!("=TEXT({}, \"aaaa\")", dec28 + 5), "土曜日"),
            (format!("=TEXT({dec28}, \"ggge年m月d日(aaa)\")"), "令和8年12月28日(月)"),
            (
                format!("=TEXT({dec28}, \"ggge\"\"年\"\"m\"\"月\"\"d\"\"日\"\"(aaaa)\")"),
                "令和8年12月28日(月曜日)",
            ),
            (format!("=TEXT({dec28}, \"ge.m.d\")"), "R8.12.28"),
            (format!("=TEXT({dec28}, \"gee/mm/dd\")"), "R08/12/28"),
            (format!("=TEXT({dec28}, \"gge年\")"), "令8年"),
            (format!("=TEXT({dec28}, \"[$-411]ggge年m月d日\")"), "令和8年12月28日"),
            // DATE 関数との組み合わせ。
            ("=TEXT(DATE(2019,5,1), \"ggge年m月d日(aaa)\")".to_owned(), "令和1年5月1日(水)"),
            ("=TEXT(DATE(2019,4,30), \"ggge年m月d日(aaa)\")".to_owned(), "平成31年4月30日(火)"),
            ("=TEXT(DATE(1989,1,8), \"ggge年m月d日(aaa)\")".to_owned(), "平成1年1月8日(日)"),
            ("=TEXT(DATE(1989,1,7), \"ggge年m月d日(aaa)\")".to_owned(), "昭和64年1月7日(土)"),
            ("=TEXT(DATE(1926,12,25), \"ggge年m月d日\")".to_owned(), "昭和1年12月25日"),
            ("=TEXT(DATE(1912,7,30), \"ggge年m月d日\")".to_owned(), "大正1年7月30日"),
            // 数値・パーセント・文字セクション・真偽値。
            ("=TEXT(1234.5, \"#,##0.00\")".to_owned(), "1,234.50"),
            ("=TEXT(0.125, \"0.0%\")".to_owned(), "12.5%"),
            ("=TEXT(\"1234\", \"#,##0\")".to_owned(), "1,234"),
            ("=TEXT(\"山田\", \"@\"\"様\"\"\")".to_owned(), "山田様"),
            ("=TEXT(\"007\", \"@\")".to_owned(), "007"),
            ("=TEXT(\"\", \"0.00\")".to_owned(), ""),
            ("=TEXT(TRUE, \"0\")".to_owned(), "TRUE"),
        ] {
            assert_eq!(eval(&formula), Value::Text(expected.to_owned()), "{formula}");
        }
        // 空セルは 0 扱い、負の日付は #VALUE!、エラーはそのまま伝播。
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 2), "=TEXT(A1, \"0.00\")").unwrap();
        assert_eq!(book.value(0, Pos::new(1, 2)), Value::Text("0.00".into()));
        assert_eq!(eval("=TEXT(-1, \"yyyy/m/d\")"), Value::Error(ErrorKind::Value));
        assert_eq!(eval("=TEXT(1/0, \"0\")"), Value::Error(ErrorKind::Div));
    }

    #[test]
    fn jis_converts_halfwidth_ascii_and_katakana() {
        for (formula, expected) in [
            ("=JIS(\"\")", ""),
            ("=JIS(\"ABCxyz012\")", "ＡＢＣｘｙｚ０１２"),
            ("=JIS(\"Hello World!\")", "Ｈｅｌｌｏ　Ｗｏｒｌｄ！"),
            ("=JIS(\"()+-*/.,:;?@[]_{}|~\")", "（）＋－＊／．，：；？＠［］＿｛｝｜～"),
            ("=JIS(\"ｱｲｳｴｵ\")", "アイウエオ"),
            ("=JIS(\"ｧｨｩｪｫｬｭｮｯｰ\")", "ァィゥェォャュョッー"),
            ("=JIS(\"｡｢｣､･\")", "。「」、・"),
            ("=JIS(\"ｶﾞｷﾞｸﾞｹﾞｺﾞ\")", "ガギグゲゴ"),
            ("=JIS(\"ｻﾞｼﾞｽﾞｾﾞｿﾞ\")", "ザジズゼゾ"),
            ("=JIS(\"ﾀﾞﾁﾞﾂﾞﾃﾞﾄﾞ\")", "ダヂヅデド"),
            ("=JIS(\"ﾊﾞﾋﾞﾌﾞﾍﾞﾎﾞ\")", "バビブベボ"),
            ("=JIS(\"ﾊﾟﾋﾟﾌﾟﾍﾟﾎﾟ\")", "パピプペポ"),
            ("=JIS(\"ｳﾞｧｲｵﾘﾝ\")", "ヴァイオリン"),
            ("=JIS(\"ｶﾞｯｺｳ ﾊﾟﾝ\")", "ガッコウ　パン"),
            // 結合できない濁点・単独の濁点/半濁点。
            ("=JIS(\"ｱﾞ\")", "ア゛"),
            ("=JIS(\"ﾞﾟ\")", "゛゜"),
            // 既に全角の文字・漢字・ひらがなはそのまま。
            ("=JIS(\"東京と大阪123\")", "東京と大阪１２３"),
            ("=JIS(456)", "４５６"),
            ("=JIS(TRUE)", "ＴＲＵＥ"),
        ] {
            assert_eq!(eval(formula), Value::Text(expected.to_owned()), "{formula}");
        }
        assert_eq!(eval("=JIS(1/0)"), Value::Error(ErrorKind::Div));
    }

    #[test]
    fn phonetic_returns_original_text_without_furigana() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), "山田太郎").unwrap();
        book.type_text(0, Pos::new(2, 1), "鈴木花子").unwrap();
        book.type_text(0, Pos::new(1, 2), "123").unwrap();
        book.type_text(0, Pos::new(2, 2), "TRUE").unwrap();
        book.type_text(0, Pos::new(3, 1), "=1/0").unwrap();

        book.type_text(0, Pos::new(1, 3), "=PHONETIC(A1)").unwrap();
        book.type_text(0, Pos::new(2, 3), "=PHONETIC(A1:A2)").unwrap();
        book.type_text(0, Pos::new(3, 3), "=PHONETIC(B1)").unwrap();
        book.type_text(0, Pos::new(4, 3), "=PHONETIC(B2)").unwrap();
        book.type_text(0, Pos::new(5, 3), "=PHONETIC(D1)").unwrap();
        book.type_text(0, Pos::new(6, 3), "=PHONETIC(A3)").unwrap();

        assert_eq!(book.value(0, Pos::new(1, 3)), Value::Text("山田太郎".into()));
        // 複数セルの範囲は左上のセルだけを返す。
        assert_eq!(book.value(0, Pos::new(2, 3)), Value::Text("山田太郎".into()));
        // 数値・真偽値・空セルは空文字。
        assert_eq!(book.value(0, Pos::new(3, 3)), Value::Text(String::new()));
        assert_eq!(book.value(0, Pos::new(4, 3)), Value::Text(String::new()));
        assert_eq!(book.value(0, Pos::new(5, 3)), Value::Text(String::new()));
        // エラーは伝播する。
        assert_eq!(book.value(0, Pos::new(6, 3)), Value::Error(ErrorKind::Div));
    }
}
