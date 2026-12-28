//! ファイルの中の数式の書き方と、アプリの中の書き方の変換。

use table_editor_core::refs::{bracket_end, is_word, quote_sheet, rewrite, word_end};
use table_editor_core::{Area, Pos};

/// `_xlfn.` を付けて書く関数。Excel 2010 より後に加わったもの。
const NEWER: &str = " ACOT ACOTH AGGREGATE ARABIC ARRAYTOTEXT BASE BETA.DIST BETA.INV BINOM.DIST \
BINOM.DIST.RANGE BINOM.INV BITAND BITLSHIFT BITOR BITRSHIFT BITXOR BYCOL BYROW CEILING.MATH \
CEILING.PRECISE CHISQ.DIST CHISQ.DIST.RT CHISQ.INV CHISQ.INV.RT CHISQ.TEST CHOOSECOLS CHOOSEROWS \
COMBINA CONCAT CONFIDENCE.NORM CONFIDENCE.T COT COTH COVARIANCE.P COVARIANCE.S CSC CSCH DAYS \
DECIMAL DETECTLANGUAGE DROP ENCODEURL ERF.PRECISE ERFC.PRECISE EXPAND EXPON.DIST F.DIST \
F.DIST.RT F.INV F.INV.RT F.TEST FIELDVALUE FILTERXML FLOOR.MATH FLOOR.PRECISE FORECAST.ETS \
FORECAST.ETS.CONFINT FORECAST.ETS.SEASONALITY FORECAST.ETS.STAT FORECAST.LINEAR FORMULATEXT \
GAMMA GAMMA.DIST GAMMA.INV GAMMALN.PRECISE GAUSS GROUPBY HSTACK HYPGEOM.DIST IFNA IFS IMAGE \
IMCOSH IMCOT IMCSC IMCSCH IMSEC IMSECH IMSINH IMTAN ISFORMULA ISOMITTED ISOWEEKNUM LAMBDA LET \
LOGNORM.DIST LOGNORM.INV MAKEARRAY MAP MAXIFS MINIFS MODE.MULT MODE.SNGL MUNIT NEGBINOM.DIST \
NORM.DIST NORM.INV NORM.S.DIST NORM.S.INV NUMBERVALUE PDURATION PERCENTILE.EXC PERCENTILE.INC \
PERCENTOF PERCENTRANK.EXC PERCENTRANK.INC PERMUTATIONA PHI PIVOTBY POISSON.DIST QUARTILE.EXC \
QUARTILE.INC RANDARRAY RANK.AVG RANK.EQ REDUCE REGEXEXTRACT REGEXREPLACE REGEXTEST RRI SCAN SEC \
SECH SEQUENCE SHEET SHEETS SKEW.P SORTBY STDEV.P STDEV.S SWITCH T.DIST T.DIST.2T T.DIST.RT T.INV \
T.INV.2T T.TEST TAKE TEXTAFTER TEXTBEFORE TEXTJOIN TEXTSPLIT TOCOL TOROW TRANSLATE TRIMRANGE \
UNICHAR UNICODE UNIQUE VALUETOTEXT VAR.P VAR.S VSTACK WEBSERVICE WEIBULL.DIST WRAPCOLS WRAPROWS \
XLOOKUP XMATCH XOR Z.TEST ";

/// 表（テーブル）の、参照に要る部分。
#[derive(Clone, Debug)]
pub struct Table {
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
fn words(text: &str, mut change: impl FnMut(&str, &str) -> Option<(String, usize)>) -> String {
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

/// `(` から始まる文字の、対になる `)` の後ろ。
fn call_end(text: &str) -> Option<usize> {
    let mut depth = 0;
    let mut quote = None;
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// ファイルの数式を、アプリの書き方にする。テーブルへの参照は、セルの番地に直す。
pub fn from_file(text: &str, tables: &[Table], sheet: usize, at: Pos) -> String {
    let plain = words(text, |word, _| {
        let mut rest = word;
        while let Some(prefix) = ["_xlfn.", "_xlws.", "_xlpm."]
            .iter()
            .find(|prefix| rest.get(..6).is_some_and(|head| head.eq_ignore_ascii_case(prefix)))
        {
            rest = &rest[prefix.len()..];
        }
        (rest.len() != word.len()).then(|| (rest.to_owned(), 0))
    });
    let plain = marks_from_calls(&plain);
    let plain = if tables.is_empty() { plain } else { tables_to_areas(&plain, tables, sheet, at) };
    format!("={plain}")
}

/// `ANCHORARRAY(A1)` を `A1#` に、`SINGLE(A1:A3)` を `@A1:A3` にする。
fn marks_from_calls(text: &str) -> String {
    words(text, |word, after| {
        let anchor = word.eq_ignore_ascii_case("ANCHORARRAY");
        if !(anchor || word.eq_ignore_ascii_case("SINGLE")) || !after.starts_with('(') {
            return None;
        }
        let end = call_end(after)?;
        let inner = marks_from_calls(&after[1..end - 1]);
        Some((if anchor { format!("{inner}#") } else { format!("@{inner}") }, end))
    })
}

fn tables_to_areas(text: &str, tables: &[Table], sheet: usize, at: Pos) -> String {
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

impl Table {
    fn column(&self, name: &str) -> Option<u32> {
        let wanted = name.to_lowercase();
        let index = self.columns.iter().position(|column| column.to_lowercase() == wanted)?;
        Some(self.area.first.column + index as u32)
    }

    fn place(&self, inner: &str, at: Pos) -> Option<String> {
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
            let name = table_editor_core::address::column_name(column);
            if this_row { format!("${name}{row}") } else { format!("${name}${row}") }
        };
        let (start, end) = (cell(top, left), cell(bottom, right));
        Some(if start == end { start } else { format!("{start}:{end}") })
    }
}

/// テーブルの列の名前が変わったとき、数式の中の名前を変える。
/// `renames` は、テーブルの名前、前の列の名前、後の列の名前。
pub fn rename_columns(text: &str, renames: &[(String, String, String)]) -> String {
    if renames.is_empty() {
        return text.to_owned();
    }
    words(text, |word, after| {
        if !after.starts_with('[') || !renames.iter().any(|r| r.0.eq_ignore_ascii_case(word)) {
            return None;
        }
        let end = bracket_end(after);
        let mut group = after[..end].to_owned();
        // 名前を入れ替えたときのために、いったん別の印を経る。
        let mine = || renames.iter().filter(|r| r.0.eq_ignore_ascii_case(word)).enumerate();
        for (index, (_, old, _)) in mine() {
            group = group
                .replace(&format!("[{}]", escape_column(old)), &format!("[\u{1}{index}\u{1}]"));
        }
        for (index, (_, _, new)) in mine() {
            group = group
                .replace(&format!("[\u{1}{index}\u{1}]"), &format!("[{}]", escape_column(new)));
        }
        Some((format!("{word}{group}"), end))
    })
}

/// なくなったテーブルや列への参照を `#REF!` にする。残すと、Excel がファイルを壊れていると見なす。
pub fn repair_tables(text: &str, tables: &[Table], old_names: &[String]) -> String {
    if old_names.is_empty() {
        return text.to_owned();
    }
    words(text, |word, after| {
        let is_old = old_names.iter().any(|name| name.eq_ignore_ascii_case(word));
        if !is_old || after.starts_with(['(', '!']) {
            return None;
        }
        let end = if after.starts_with('[') { bracket_end(after) } else { 0 };
        let inner = if end > 0 { &after[1..end - 1] } else { "" };
        let table = tables.iter().find(|table| table.name.eq_ignore_ascii_case(word));
        let found = table.and_then(|table| table.place(inner, table.area.last));
        found.is_none().then(|| ("#REF!".to_owned(), end))
    })
}

/// テーブルの名前を含むか。
pub fn mentions_table(text: &str, names: &[String]) -> bool {
    let mut found = false;
    if !names.is_empty() {
        words(text, |word, _| {
            found |= names.iter().any(|name| name.eq_ignore_ascii_case(word));
            None
        });
    }
    found
}

fn escape_column(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if matches!(c, '[' | ']' | '#' | '\'' | '@') {
            out.push('\'');
        }
        out.push(c);
    }
    out
}

/// アプリの数式を、ファイルの書き方にする。先頭の `=` は付かない。
pub fn to_file(text: &str) -> String {
    let text = text.strip_prefix('=').unwrap_or(text);
    let text = marks_to_calls(text);
    let locals = local_names(&text);
    words(&text, |word, after| {
        if after.starts_with('(') {
            let upper = word.to_ascii_uppercase();
            if upper == "FILTER" || upper == "SORT" {
                return Some((format!("_xlfn._xlws.{upper}"), 0));
            }
            if upper == "ANCHORARRAY" || upper == "SINGLE" || NEWER.contains(&format!(" {upper} "))
            {
                return Some((format!("_xlfn.{upper}"), 0));
            }
        }
        let local = locals.iter().any(|name| name.eq_ignore_ascii_case(word));
        local.then(|| (format!("_xlpm.{word}"), 0))
    })
}

/// `A1#` を `ANCHORARRAY(A1)` に、`@A1:A3` を `SINGLE(A1:A3)` にする。
fn marks_to_calls(text: &str) -> String {
    if !text.contains(['#', '@']) {
        return text.to_owned();
    }
    // 参照を印で包んでから、隣の記号を見る。
    let marked = rewrite(text, |found| {
        Some(match found.shape {
            Some(shape) => format!("\u{1}{}{shape}\u{2}", found.prefix),
            None => found.prefix.to_owned(),
        })
    });
    let mut out = String::new();
    let mut rest = marked.as_str();
    while let Some(start) = rest.find('\u{1}') {
        let Some(end) = rest[start..].find('\u{2}').map(|end| start + end) else { break };
        let (before, place, after) = (&rest[..start], &rest[start + 1..end], &rest[end + 1..]);
        let single = before.ends_with('@');
        out.push_str(before.strip_suffix('@').unwrap_or(before));
        let anchor = after.starts_with('#');
        let place = if anchor { format!("ANCHORARRAY({place})") } else { place.to_owned() };
        out.push_str(&if single { format!("SINGLE({place})") } else { place });
        rest = if anchor { &after[1..] } else { after };
    }
    out.push_str(rest);
    out
}

/// LET と LAMBDA の中で付けた名前。
fn local_names(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    words(text, |word, after| {
        let is_let = word.eq_ignore_ascii_case("LET");
        if (is_let || word.eq_ignore_ascii_case("LAMBDA"))
            && after.starts_with('(')
            && let Some(end) = call_end(after)
        {
            let arguments = arguments(&after[1..end - 1]);
            let last = arguments.len().saturating_sub(1);
            for (index, argument) in arguments[..last].iter().enumerate() {
                let name = argument.trim();
                if (!is_let || index % 2 == 0) && !name.is_empty() && word_end(name) == name.len() {
                    found.push(name.to_owned());
                }
            }
        }
        None
    });
    found
}

fn arguments(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let (mut start, mut depth, mut quote) = (0, 0, None);
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '{' | '[') => depth += 1,
            (None, ')' | '}' | ']') => depth -= 1,
            (None, ',') if depth == 0 => {
                found.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(&text[start..]);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_come_off_and_go_back() {
        for (file, app) in [
            ("_xlfn.XLOOKUP(\"_xlfn.a\",A1:A2,B1:B2)", "=XLOOKUP(\"_xlfn.a\",A1:A2,B1:B2)"),
            ("_xlfn._xlws.FILTER(A1:A3,B1:B3)", "=FILTER(A1:A3,B1:B3)"),
            ("SUM(_xlfn.ANCHORARRAY(Sheet1!A1))", "=SUM(Sheet1!A1#)"),
            ("_xlfn.SINGLE(A1:A3)*2", "=@A1:A3*2"),
            ("_xlfn.LET(_xlpm.x,2,_xlpm.y,_xlpm.x+1,_xlpm.x*_xlpm.y)", "=LET(x,2,y,x+1,x*y)"),
            ("_xlfn.MAP(A1:A3,_xlfn.LAMBDA(_xlpm.v,_xlpm.v+1))", "=MAP(A1:A3,LAMBDA(v,v+1))"),
            ("STDEV(A1:A2)+_xlfn.STDEV.S(A1:A2)", "=STDEV(A1:A2)+STDEV.S(A1:A2)"),
        ] {
            assert_eq!(from_file(file, &[], 0, Pos::new(1, 1)), app);
            assert_eq!(to_file(app), file);
        }
    }

    #[test]
    fn tables_become_places() {
        let table = Table {
            name: "売上表".into(),
            sheet: 1,
            sheet_name: "My Data".into(),
            area: Area::parse("B2:D6").unwrap(),
            header: true,
            totals: true,
            columns: ["品名", "金額", "a[b]#"].map(str::to_owned).to_vec(),
        };
        let read =
            |text, sheet| from_file(text, std::slice::from_ref(&table), sheet, Pos::new(4, 9));
        assert_eq!(read("SUM(売上表[金額])", 1), "=SUM($C$3:$C$5)");
        assert_eq!(read("SUM(売上表[金額])", 0), "=SUM('My Data'!$C$3:$C$5)");
        assert_eq!(read("売上表[[#This Row],[金額]]*2", 1), "=$C4*2");
        assert_eq!(read("SUM(売上表[[#All],[品名]:[金額]])", 1), "=SUM($B$2:$C$6)");
        assert_eq!(read("売上表[[#Totals],[a'[b']'#]]", 1), "=$D$6");
        assert_eq!(read("ROWS(売上表)&\"売上表[金額]\"", 1), "=ROWS($B$3:$D$5)&\"売上表[金額]\"");
        assert_eq!(read("SUM(売上表[なし])", 1), "=SUM(売上表[なし])");
    }

    #[test]
    fn renamed_columns_are_followed() {
        let renames = [("T", "a", "b"), ("T", "b", "a#")]
            .map(|(t, old, new)| (t.to_owned(), old.to_owned(), new.to_owned()));
        assert_eq!(
            rename_columns("SUM(T[a])+T[[#This Row],[b]]+U[a]&\"T[a]\"", &renames),
            "SUM(T[b])+T[[#This Row],[a'#]]+U[a]&\"T[a]\""
        );
    }
}
