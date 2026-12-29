//! VBA の文を、日本語の短い説明にする。わからないものは `None` を返し、推測では書かない。

use std::collections::HashSet;

use crate::source::{
    date_end, is_word, keyword, keywords, outside_strings, split_at_word, string_end,
};

/// 式の入れ子の上限。壊れたコードで、スタックを使い切らないため。
const MAX_DEPTH: usize = 40;
/// 1つの文の長さ（VBA では 1,023 字が 25 行まで）と、続けてつなげる部品の数の上限。
const MAX_TEXT: usize = 80_000;
const MAX_LINKS: usize = 200;

/// 説明に使う、周りの情報。
pub struct Context<'a> {
    /// ブックの中の手続きの名前（小文字）。
    pub procedures: &'a HashSet<String>,
    /// `With` で指しているもの。
    pub with: Option<String>,
}

/// 説明と、呼び出している手続き。
#[derive(Default)]
pub struct Said {
    pub text: Option<String>,
    pub calls: Option<String>,
}

// ---- 字句 ----

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Word,
    Number,
    Text,
    Date,
    Sign,
}

#[derive(Clone, Copy, Debug)]
struct Lexeme<'a> {
    kind: Kind,
    text: &'a str,
    start: usize,
    /// 前に空白があるか。`Foo (1)` と `Foo(1)` を見分ける。
    apart: bool,
}

fn lex(text: &str) -> Option<Vec<Lexeme<'_>>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut apart = false;
    while let Some(c) = text[at..].chars().next() {
        let run = |test: &dyn Fn(char) -> bool| {
            text[at..].find(|c| !test(c)).map_or(text.len(), |n| at + n)
        };
        let (kind, end) = match c {
            _ if c.is_whitespace() => {
                at += c.len_utf8();
                apart = true;
                continue;
            }
            '"' => (Kind::Text, string_end(text, at)),
            '#' if date_end(text, at).is_some() => (Kind::Date, date_end(text, at)?),
            '0'..='9' => (Kind::Number, number_end(text, at)),
            '[' => (Kind::Word, at + text[at..].find(']')? + 1),
            '&' if text[at + 1..].starts_with(['H', 'h', 'O', 'o'])
                && !out.last().is_some_and(ends_value) =>
            {
                (Kind::Number, number_end(text, at + 1))
            }
            _ if is_word(c) => {
                let end = run(&is_word);
                // 型を表す記号は、名前の一部とみなす。
                let typed = text[end..].starts_with(['$', '%', '!', '@']);
                (Kind::Word, end + usize::from(typed && !text[end..].starts_with("! ")))
            }
            '<' | '>' | ':' if text[at + 1..].starts_with(['=', '>']) => (Kind::Sign, at + 2),
            _ => (Kind::Sign, at + c.len_utf8()),
        };
        out.push(Lexeme { kind, text: &text[at..end], start: at, apart });
        at = end;
        apart = false;
    }
    Some(out)
}

fn ends_value(last: &Lexeme) -> bool {
    last.kind != Kind::Sign || last.text == ")"
}

fn number_end(text: &str, at: usize) -> usize {
    let body = &text[at..];
    let mut end =
        body.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).unwrap_or(body.len());
    // `1.5E+3`
    if body[..end].ends_with(['e', 'E']) && body[end..].starts_with(['+', '-']) {
        let rest = &body[end + 1..];
        end += 1 + rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    }
    let typed = body[end..].starts_with(['&', '#', '!', '@', '%']);
    // `1&` は型の印。`1 & x` とは空白で見分ける。
    at + end + usize::from(typed)
}

// ---- 式 ----

#[derive(Clone, Debug)]
enum Node {
    Number,
    Text(String),
    Date,
    Word,
    Member(Option<Box<Expr>>, String),
    Call(Box<Expr>, Vec<(Option<String>, Expr)>),
    Two(&'static str, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Minus,
    Group(Box<Expr>),
    /// 省いた引数。
    Missing,
}

#[derive(Clone, Debug)]
struct Expr {
    node: Node,
    /// 元のコード。
    text: String,
}

struct Reader<'a> {
    source: &'a str,
    all: Vec<Lexeme<'a>>,
    at: usize,
    depth: usize,
    links: usize,
}

/// 二項の演算子と、結び付きの強さ。
const OPERATORS: [(&str, u8); 18] = [
    ("Or", 1),
    ("Xor", 1),
    ("And", 2),
    ("=", 4),
    ("<>", 4),
    ("<=", 4),
    (">=", 4),
    ("<", 4),
    (">", 4),
    ("Like", 4),
    ("Is", 4),
    ("&", 5),
    ("+", 6),
    ("-", 6),
    ("Mod", 7),
    ("\\", 8),
    ("*", 9),
    ("/", 9),
];

impl<'a> Reader<'a> {
    fn new(source: &'a str) -> Option<Self> {
        if source.len() > MAX_TEXT {
            return None;
        }
        Some(Self { source, all: lex(source)?, at: 0, depth: 0, links: 0 })
    }

    /// 部品を1つつなげる。1つごとに元のコードを写すので、数を限る。
    fn link(&mut self) -> Option<()> {
        self.links += 1;
        (self.links <= MAX_LINKS).then_some(())
    }

    fn peek(&self) -> Option<Lexeme<'a>> {
        self.all.get(self.at).copied()
    }

    fn is(&self, sign: &str) -> bool {
        self.peek().is_some_and(|l| l.kind == Kind::Sign && l.text == sign)
    }

    fn take(&mut self, sign: &str) -> bool {
        let found = self.is(sign);
        self.at += usize::from(found);
        found
    }

    fn is_done(&self) -> bool {
        self.at == self.all.len()
    }

    /// `from` 番目の字句から、今の場所の前までの、元のコード。
    fn text(&self, from: usize) -> String {
        let start = self.all.get(from).map_or(self.source.len(), |l| l.start);
        let end = self.at.checked_sub(1).map_or(0, |i| self.all[i].start + self.all[i].text.len());
        self.source.get(start..end).unwrap_or_default().to_owned()
    }

    fn expr(&mut self, least: u8) -> Option<Expr> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let from = self.at;
        let mut left = self.first()?;
        while let Some(next) = self.peek().filter(|l| matches!(l.kind, Kind::Sign | Kind::Word)) {
            let known = OPERATORS.iter().find(|(name, _)| name.eq_ignore_ascii_case(next.text));
            let Some(&(name, power)) = known.filter(|(_, power)| *power >= least) else { break };
            self.at += 1;
            self.link()?;
            let right = self.expr(power + 1)?;
            let node = Node::Two(name, Box::new(left), Box::new(right));
            left = Expr { node, text: self.text(from) };
        }
        self.depth -= 1;
        Some(left)
    }

    fn first(&mut self) -> Option<Expr> {
        let from = self.at;
        let next = self.peek()?;
        let node = match (next.kind, next.text) {
            (Kind::Sign, "-") => {
                self.at += 1;
                self.expr(10)?;
                Node::Minus
            }
            (Kind::Word, word) if word.eq_ignore_ascii_case("Not") => {
                self.at += 1;
                Node::Not(Box::new(self.expr(3)?))
            }
            _ => return self.postfix(),
        };
        Some(Expr { node, text: self.text(from) })
    }

    fn postfix(&mut self) -> Option<Expr> {
        let from = self.at;
        let next = self.peek()?;
        self.at += 1;
        let node = match (next.kind, next.text) {
            (Kind::Number, _) => Node::Number,
            (Kind::Date, _) => Node::Date,
            (Kind::Text, text) => {
                let inside = text.strip_prefix('"')?.strip_suffix('"')?;
                Node::Text(inside.replace("\"\"", "\""))
            }
            (Kind::Sign, "(") => {
                let inside = self.expr(0)?;
                self.take(")").then_some(())?;
                Node::Group(Box::new(inside))
            }
            (Kind::Sign, ".") => Node::Member(None, self.name()?),
            (Kind::Word, word)
                if ["New", "TypeOf", "AddressOf", "ByVal"]
                    .iter()
                    .any(|w| w.eq_ignore_ascii_case(word)) =>
            {
                return None;
            }
            (Kind::Word, _) => Node::Word,
            _ => return None,
        };
        let mut made = Expr { node, text: self.text(from) };
        loop {
            let node = if self.peek().is_some_and(|l| l.text == "." && !l.apart) {
                self.at += 1;
                Node::Member(Some(Box::new(made)), self.name()?)
            } else if self.peek().is_some_and(|l| l.text == "(" && !l.apart) {
                self.at += 1;
                let args = if self.is(")") { Vec::new() } else { self.arguments()? };
                self.take(")").then_some(())?;
                Node::Call(Box::new(made), args)
            } else if self.is("^") {
                // べき乗は、元の形のまま見せる。
                self.at += 1;
                self.expr(10)?;
                Node::Minus
            } else {
                return Some(made);
            };
            self.link()?;
            made = Expr { node, text: self.text(from) };
        }
    }

    fn name(&mut self) -> Option<String> {
        let next = self.peek().filter(|l| l.kind == Kind::Word)?;
        self.at += 1;
        Some(next.text.to_owned())
    }

    fn arguments(&mut self) -> Option<Vec<(Option<String>, Expr)>> {
        let mut all = Vec::new();
        loop {
            if self.is(",") || self.is(")") || self.is_done() {
                all.push((None, Expr { node: Node::Missing, text: String::new() }));
            } else {
                let named = self.all.get(self.at + 1).is_some_and(|l| l.text == ":=");
                let name = if named { self.name() } else { None };
                self.at += usize::from(named);
                all.push((name, self.expr(0)?));
            }
            if !self.take(",") {
                return Some(all);
            }
        }
    }
}

fn parse(text: &str) -> Option<Expr> {
    let mut reader = Reader::new(text)?;
    let found = reader.expr(0)?;
    reader.is_done().then_some(found)
}

// ---- 名前と値 ----

/// 名前の後ろに付けて読む、性質。
const PROPERTIES: [(&str, &str); 30] = [
    ("value", "の値"),
    ("value2", "の値"),
    ("text", "の表示"),
    ("formula", "の数式"),
    ("formular1c1", "の数式"),
    ("name", "の名前"),
    ("count", "の数"),
    ("row", "の行番号"),
    ("column", "の列番号"),
    ("rows", "の行"),
    ("columns", "の列"),
    ("cells", "のセル"),
    ("address", "の場所"),
    ("entirerow", "の行全体"),
    ("entirecolumn", "の列全体"),
    ("numberformat", "の表示形式"),
    ("numberformatlocal", "の表示形式"),
    ("columnwidth", "の列の幅"),
    ("rowheight", "の行の高さ"),
    ("interior", "の塗り"),
    ("font", "の文字"),
    ("color", "の色"),
    ("colorindex", "の色の番号"),
    ("bold", "の太字"),
    ("size", "の大きさ"),
    ("path", "のフォルダ"),
    ("fullname", "の場所と名前"),
    ("usedrange", "の使っている範囲"),
    ("currentregion", "の周りの表"),
    ("horizontalalignment", "の横の配置"),
];

impl Context<'_> {
    /// 値としての読み方。わからなければ、元のコード。
    fn value(&self, expr: &Expr) -> String {
        self.noun(expr).unwrap_or_else(|| expr.text.clone())
    }

    fn noun(&self, expr: &Expr) -> Option<String> {
        match &expr.node {
            Node::Text(text) if text.is_empty() => Some("空の文字".to_owned()),
            Node::Text(text) => Some(format!("「{text}」")),
            Node::Number | Node::Date | Node::Minus | Node::Missing => None,
            Node::Word => {
                let word = expr.text.to_lowercase();
                let known = match word.as_str() {
                    "activesheet" => "今のシート",
                    "activecell" => "選んでいるセル",
                    "selection" => "選んでいる範囲",
                    "activeworkbook" => "今のブック",
                    "thisworkbook" => "このブック",
                    "vbcrlf" | "vbnewline" | "vblf" | "vbcr" => "改行",
                    "vbtab" => "タブ",
                    "vbnullstring" => "空の文字",
                    "nothing" => "なし（Nothing）",
                    "date" => "今日の日付",
                    "now" => "今の日時",
                    "time" => "今の時刻",
                    "cells" => "すべてのセル",
                    _ => {
                        let inside = expr.text.strip_prefix('[')?.strip_suffix(']')?;
                        return is_address(inside).then(|| format!("セル {inside}"));
                    }
                };
                Some(known.to_owned())
            }
            Node::Member(of, name) => {
                let name = name.to_lowercase();
                if let Some(of) = of {
                    let word = of.text.to_lowercase();
                    // `Application.` と、よく使う関数の置き場所は省く。
                    if ["application", "excel", "vba"].contains(&word.as_str()) {
                        let node = Node::Word;
                        return self.noun(&Expr { node, text: name });
                    }
                }
                let of = self.owner(of.as_deref())?;
                let (_, after) = PROPERTIES.iter().find(|(key, _)| *key == name)?;
                Some(format!("{of}{after}"))
            }
            Node::Call(of, args) => self.called(of, args),
            Node::Group(inside) => Some(format!("（{}）", self.value(inside))),
            Node::Two("&", ..) => {
                let mut parts = Vec::new();
                self.joined(expr, &mut parts);
                Some(format!("{}をつなげた文字", listed(&parts)))
            }
            Node::Two(sign, left, right) => {
                let sign = match *sign {
                    "+" => "+",
                    "-" => "-",
                    "*" => "×",
                    "/" => "÷",
                    _ => return None,
                };
                Some(format!("{} {sign} {}", self.value(left), self.value(right)))
            }
            Node::Not(_) => None,
        }
    }

    /// 持ち主の読み方。`.Value` のように省いてあれば、`With` のもの。
    fn owner(&self, of: Option<&Expr>) -> Option<String> {
        match of {
            None => self.with.clone(),
            Some(of) => {
                // 変数の名前は、そのまま読む。
                let plain = matches!(of.node, Node::Word).then(|| of.text.clone());
                self.noun(of).or(plain)
            }
        }
    }

    fn joined(&self, expr: &Expr, parts: &mut Vec<String>) {
        if let Node::Two("&", left, right) = &expr.node {
            self.joined(left, parts);
            parts.push(self.value(right));
        } else {
            parts.push(self.value(expr));
        }
    }

    /// `Range("A1")`・`Len(x)` など。
    fn called(&self, of: &Expr, args: &[(Option<String>, Expr)]) -> Option<String> {
        if args.iter().any(|(name, _)| name.is_some()) {
            return None;
        }
        let args: Vec<&Expr> = args.iter().map(|(_, arg)| arg).collect();
        let (before, name) = match &of.node {
            Node::Word => (String::new(), of.text.to_lowercase()),
            Node::Member(Some(of), name)
                if ["application", "excel", "vba", "worksheetfunction"]
                    .contains(&of.text.to_lowercase().as_str())
                    || of.text.eq_ignore_ascii_case("Application.WorksheetFunction") =>
            {
                (String::new(), name.to_lowercase())
            }
            Node::Member(of, name) => {
                (format!("{}の", self.owner(of.as_deref())?), name.to_lowercase())
            }
            _ => return None,
        };
        let value = |i: usize| self.value(args[i]);
        let literal = |i: usize| match &args[i].node {
            Node::Text(text) => Some(text.as_str()),
            _ => None,
        };
        let said = match (name.trim_end_matches('$'), args.len()) {
            ("range", 1) => {
                let place = literal(0)?;
                let kind = if is_address(place) { "セル" } else { "名前" };
                format!("{kind} {place}")
            }
            ("range", 2) => format!("{} から {} まで", value(0), value(1)),
            ("cells", 2) if args[0].text.to_lowercase().ends_with("rows.count") => {
                let column = literal(1).map(|name| format!("{name} 列"));
                let column = column.unwrap_or_else(|| format!("{} 列目", value(1)));
                format!("{column}の一番下のセル")
            }
            ("cells", 2) => match literal(1) {
                Some(column) => format!("{column} 列の {} 行目のセル", value(0)),
                None => format!("{} 行目、{} 列目のセル", value(0), value(1)),
            },
            ("rows", 1) => format!("{} 行目", literal(0).map_or_else(|| value(0), str::to_owned)),
            ("columns", 1) => match literal(0) {
                Some(column) => format!("{column} 列"),
                None => format!("{} 列目", value(0)),
            },
            ("worksheets" | "sheets", 1) => match (&args[0].node, literal(0)) {
                (_, Some(sheet)) => format!("シート「{sheet}」"),
                (Node::Number, _) => format!("{} 番目のシート", args[0].text),
                _ => format!("シート（{}）", args[0].text),
            },
            ("workbooks", 1) => match literal(0) {
                Some(book) => format!("ブック「{book}」"),
                None => format!("ブック（{}）", args[0].text),
            },
            ("offset", 2) => format!("下へ {}、右へ {} ずれたセル", value(0), value(1)),
            ("resize", 2) => format!("{} 行 × {} 列の範囲", value(0), value(1)),
            ("end", 1) => {
                let way = match args[0].text.to_lowercase().as_str() {
                    "xlup" => "上",
                    "xldown" => "下",
                    "xltoleft" => "左",
                    "xltoright" => "右",
                    _ => return None,
                };
                let from = before.strip_suffix('の')?;
                return Some(format!("{from}から{way}へたどった、データの端のセル"));
            }
            _ if !before.is_empty() => return None,
            ("len", 1) => format!("{} の文字数", value(0)),
            ("left", 2) => format!("{} の左から {} 文字", value(0), value(1)),
            ("right", 2) => format!("{} の右から {} 文字", value(0), value(1)),
            ("mid", 3) => format!("{} の {} 文字目から {} 文字", value(0), value(1), value(2)),
            ("trim", 1) => format!("前後の空白を除いた {}", value(0)),
            ("ucase", 1) => format!("大文字にした {}", value(0)),
            ("lcase", 1) => format!("小文字にした {}", value(0)),
            ("replace", 3) => {
                format!("{} の {} を {} に置き換えた文字", value(0), value(1), value(2))
            }
            ("year", 1) => format!("{} の年", value(0)),
            ("month", 1) => format!("{} の月", value(0)),
            ("day", 1) => format!("{} の日", value(0)),
            ("abs", 1) => format!("{} の絶対値", value(0)),
            ("ubound", 1) => format!("{} の最後の番号", value(0)),
            ("lbound", 1) => format!("{} の最初の番号", value(0)),
            ("format", 2) => format!("{} の形にした {}", value(1), value(0)),
            ("inputbox", 1) => format!("{} と尋ねて、入力してもらった文字", value(0)),
            ("sum", 1) => format!("{} の合計", value(0)),
            ("max", 1) => format!("{} の最大", value(0)),
            ("min", 1) => format!("{} の最小", value(0)),
            ("average", 1) => format!("{} の平均", value(0)),
            ("counta", 1) => format!("{} の空でないセルの数", value(0)),
            _ => return None,
        };
        Some(format!("{before}{said}"))
    }

    // ---- 条件 ----

    /// 「a が 0 より大きい」のような形。後ろに「なら」「か」を付けられる。
    pub fn condition(&self, text: &str) -> Option<String> {
        self.truth(&parse(text)?)
    }

    fn truth(&self, expr: &Expr) -> Option<String> {
        match &expr.node {
            Node::Two(sign @ ("And" | "Or"), left, right) => {
                let side = |side: &Expr| {
                    let said = self.truth(side)?;
                    // 「かつ」と「または」が混ざる所は、囲んで見分ける。
                    let mixed = matches!(side.node, Node::Two(inner @ ("And" | "Or"), ..) if inner != *sign);
                    Some(if mixed { format!("（{said}）") } else { said })
                };
                let word = if *sign == "And" { "かつ" } else { "または" };
                Some(format!("{}、{word} {}", side(left)?, side(right)?))
            }
            Node::Group(inside) => Some(format!("（{}）", self.truth(inside)?)),
            Node::Not(inside) => self.falsehood(inside),
            Node::Two("Is", left, right) if right.text.eq_ignore_ascii_case("Nothing") => {
                Some(format!("{} が空（Nothing）", self.value(left)))
            }
            Node::Two(sign @ ("=" | "<>"), left, right) => {
                let name = self.value(left);
                let empty = matches!(&right.node, Node::Text(text) if text.is_empty())
                    || right.text.eq_ignore_ascii_case("vbNullString");
                Some(match (*sign, empty) {
                    ("=", true) => format!("{name} が空"),
                    (_, true) => format!("{name} が空ではない"),
                    ("=", _) => format!("{name} が {} と同じ", self.value(right)),
                    _ => format!("{name} が {} と違う", self.value(right)),
                })
            }
            Node::Two(sign, left, right) => {
                let (a, b) = (self.value(left), self.value(right));
                Some(match *sign {
                    "<" => format!("{a} が {b} より小さい"),
                    ">" => format!("{a} が {b} より大きい"),
                    "<=" => format!("{a} が {b} 以下"),
                    ">=" => format!("{a} が {b} 以上"),
                    "Like" => format!("{a} が {b} の形に合う"),
                    _ => return None,
                })
            }
            Node::Call(of, args) if args.len() == 1 => {
                let name = self.value(&args[0].1);
                let said = match of.text.to_lowercase().as_str() {
                    "isempty" => format!("{name} が空"),
                    "isnumeric" => format!("{name} が数値"),
                    "isdate" => format!("{name} が日付"),
                    "iserror" => format!("{name} がエラー"),
                    _ => return self.yes(expr),
                };
                Some(said)
            }
            Node::Word | Node::Member(..) | Node::Call(..) => self.yes(expr),
            _ => None,
        }
    }

    fn yes(&self, expr: &Expr) -> Option<String> {
        Some(format!("{} が True", self.value(expr)))
    }

    fn falsehood(&self, expr: &Expr) -> Option<String> {
        match &expr.node {
            Node::Group(inside) => self.falsehood(inside),
            Node::Two("Is", left, right) if right.text.eq_ignore_ascii_case("Nothing") => {
                Some(format!("{} がある", self.value(left)))
            }
            Node::Word | Node::Member(..) => Some(format!("{} が False", self.value(expr))),
            Node::Call(..) => {
                let said = self.truth(expr)?;
                Some(match said.strip_suffix("True") {
                    Some(start) => format!("{start}False"),
                    None => format!("{said}ではない"),
                })
            }
            _ => Some(format!("「{}」ではない", tidy(&self.truth(expr)?))),
        }
    }

    /// `Case` の条件。`subject` は、比べるもの。
    pub fn case(&self, subject: &str, text: &str) -> Option<String> {
        let subject = self.value(&parse(subject)?);
        let mut reader = Reader::new(text)?;
        let mut all = Vec::new();
        loop {
            if reader.peek().is_some_and(|l| l.text.eq_ignore_ascii_case("Is")) {
                reader.at += 1;
                let sign = reader.peek()?.text;
                reader.at += 1;
                let to = self.value(&reader.expr(5)?);
                all.push(match sign {
                    "<" => format!("{to} より小さい"),
                    ">" => format!("{to} より大きい"),
                    "<=" => format!("{to} 以下"),
                    ">=" => format!("{to} 以上"),
                    "=" => to,
                    "<>" => format!("{to} 以外"),
                    _ => return None,
                });
            } else {
                let from = self.value(&reader.expr(5)?);
                let ranged = reader.peek().is_some_and(|l| l.text.eq_ignore_ascii_case("To"));
                if ranged {
                    reader.at += 1;
                    all.push(format!("{from} から {} まで", self.value(&reader.expr(5)?)));
                } else {
                    all.push(from);
                }
            }
            if !reader.take(",") {
                break;
            }
        }
        reader.is_done().then(|| format!("{subject} が {}", all.join("、または ")))
    }

    // ---- くり返し ----

    pub fn counting(&self, text: &str) -> Option<String> {
        let (name, rest) = text.split_once('=')?;
        let (from, rest) = split_at_word(rest, "To")?;
        let (to, step) = split_at_word(rest, "Step").map_or((rest, None), |(to, s)| (to, Some(s)));
        let read = |text: &str| Some(self.value(&parse(text)?));
        let (from, to) = (read(from)?, read(to)?);
        let step = match step.map(str::trim) {
            None | Some("1") => "1 ずつ増やしながら".to_owned(),
            Some(step) => match step.strip_prefix('-') {
                Some(size) => format!("{} ずつ減らしながら", read(size)?),
                None => format!("{} ずつ変えながら", read(step)?),
            },
        };
        Some(format!("{} を {from} から {to} まで {step}くり返す", name.trim()))
    }

    pub fn each(&self, text: &str) -> Option<String> {
        let (name, of) = split_at_word(text, "In")?;
        Some(format!("{} を 1 つずつ {name} に取り出して、くり返す", self.target(of)?))
    }

    /// `With` などの対象。
    pub fn target(&self, text: &str) -> Option<String> {
        let expr = parse(text)?;
        Some(match &expr.node {
            Node::Word if self.noun(&expr).is_none() => match text.trim().to_lowercase().as_str() {
                "worksheets" | "sheets" => "すべてのシート".to_owned(),
                "workbooks" => "開いているすべてのブック".to_owned(),
                _ => expr.text,
            },
            _ => self.value(&expr),
        })
    }

    // ---- 文 ----

    pub fn statement(&self, text: &str) -> Said {
        let calls = self.call(text);
        let said = self.declared(text).or_else(|| self.special(text));
        if let Some(name) = calls {
            let put = self.assigned(text);
            // 値が呼び出しだけか、計算の一部として使っているか。
            let only = |value: &Expr| match &value.node {
                Node::Word => true,
                Node::Call(of, _) => {
                    !matches!(of.node, Node::Call(..))
                        && of.text.to_lowercase().ends_with(&name.to_lowercase())
                }
                Node::Member(..) => value.text.to_lowercase().ends_with(&name.to_lowercase()),
                _ => false,
            };
            let text = match (said, put) {
                (Some(said), _) => said,
                (None, Some((to, value))) if !only(&value) => {
                    format!("手続き「{name}」を使って計算し、結果を {to} に入れる")
                }
                (None, Some((to, _))) => {
                    format!("手続き「{name}」を呼び出し、結果を {to} に入れる")
                }
                (None, None) => format!("手続き「{name}」を呼び出す"),
            };
            return Said { text: Some(text), calls: Some(name) };
        }
        let text = said.or_else(|| self.put(text)).or_else(|| self.act(text));
        Said { text, calls: None }
    }

    /// ブックの中の手続きを呼んでいれば、その名前。
    fn call(&self, text: &str) -> Option<String> {
        let known = |name: &str| self.procedures.contains(&name.to_lowercase());
        if let Some(rest) = keywords(text, "Application.Run").or_else(|| {
            let (head, rest) = text.split_at_checked("Application.Run".len())?;
            head.eq_ignore_ascii_case("Application.Run").then_some(rest)
        }) {
            let Node::Text(name) = parse(rest.split(',').next()?.trim())?.node else { return None };
            let name = name.rsplit(['!', '.']).next()?.to_owned();
            return known(&name).then_some(name);
        }
        let body = keyword(text, "Call").unwrap_or(text).trim_start();
        let body = match self.split_assignment(body) {
            Some((_, value)) => value,
            None => body,
        };
        let end = body.find(|c| !(is_word(c) || c == '.')).unwrap_or(body.len());
        let (head, rest) = body.split_at(end);
        // `名前 = …` は、関数の結果を決める文。呼び出しではない。
        if rest.trim_start().starts_with('=') {
            return None;
        }
        let name = head.rsplit('.').next()?;
        // 変数の中の同じ名前の機能（`obj.Save` など）は、呼び出しとみなさない。
        let owner = head.strip_suffix(name)?.trim_end_matches('.');
        let own =
            owner.is_empty() || owner.eq_ignore_ascii_case("Me") || known(&format!("{owner}."));
        (own && known(name)).then(|| name.to_owned())
    }

    fn split_assignment<'a>(&self, text: &'a str) -> Option<(&'a str, &'a str)> {
        let body = ["Set", "Let"].iter().find_map(|word| keyword(text, word)).unwrap_or(text);
        let mut reader = Reader::new(body)?;
        reader.postfix()?;
        let at = reader.peek().filter(|l| l.text == "=")?.start;
        Some((body[..at].trim(), body[at + 1..].trim()))
    }

    /// 入れる先と値。
    fn assigned(&self, text: &str) -> Option<(String, Expr)> {
        let (to, value) = self.split_assignment(text)?;
        let to = parse(to)?;
        // 「の値に入れる」は、「に入れる」と読む。
        let said = self.value(&to);
        let said = said.strip_suffix("の値").unwrap_or(&said).to_owned();
        Some((said, parse(value)?))
    }

    fn put(&self, text: &str) -> Option<String> {
        let (to, value) = self.assigned(text)?;
        let (name, _) = self.split_assignment(text)?;
        let on = |yes: &str, no: &str| match value.text.to_lowercase().as_str() {
            "true" => Some(yes.to_owned()),
            "false" => Some(no.to_owned()),
            _ => None,
        };
        match name.to_lowercase().as_str() {
            "application.screenupdating" => return on("画面の更新を戻す", "画面の更新を止める"),
            "application.displayalerts" => {
                return on(
                    "確認のメッセージを出すようにする",
                    "確認のメッセージを出さないようにする",
                );
            }
            "application.enableevents" => {
                return on("イベントの処理を戻す", "イベントの処理を止める");
            }
            "application.calculation" => {
                return match value.text.to_lowercase().as_str() {
                    "xlcalculationmanual" | "xlmanual" => Some("数式の計算を手動にする".to_owned()),
                    "xlcalculationautomatic" | "xlautomatic" => {
                        Some("数式の計算を自動に戻す".to_owned())
                    }
                    _ => None,
                };
            }
            "application.statusbar" if value.text.eq_ignore_ascii_case("False") => {
                return Some("下端の表示を元に戻す".to_owned());
            }
            "application.statusbar" => {
                return Some(format!("下端に {} を表示する", self.value(&value)));
            }
            _ => {}
        }
        // `i = i + 1`
        if let Node::Two(sign @ ("+" | "-"), left, right) = &value.node
            && left.text.eq_ignore_ascii_case(name)
        {
            let word = if *sign == "+" { "増やす" } else { "減らす" };
            // 文字をつなぐ `+` と見分けられないときは、値として書く。
            if matches!(right.node, Node::Number) {
                return Some(format!("{to} を {} {word}", right.text));
            }
        }
        if value.text.eq_ignore_ascii_case("Nothing") {
            return Some(format!("{to} を空（Nothing）にする"));
        }
        if keyword(text, "Set").is_some() {
            return Some(format!("{to} で {} を指すようにする", self.value(&value)));
        }
        if let Some(of) = to.strip_suffix("の太字") {
            return on(&format!("{of}を太字にする"), &format!("{of}の太字をやめる"));
        }
        Some(format!("{to} に {} を入れる", self.value(&value)))
    }

    /// 宣言。
    fn declared(&self, text: &str) -> Option<String> {
        let words = [("Dim", "使う変数"), ("Static", "値を残す変数"), ("Const", "決まった値")];
        for (word, what) in words {
            if let Some(rest) = keyword(text, word) {
                let names = names(rest)?;
                return Some(format!("{what} {} を用意する", names.join("、")));
            }
        }
        let rest = keyword(text, "ReDim")?.trim_start();
        let (rest, kept) = match keyword(rest, "Preserve") {
            Some(rest) => (rest, "中身を残して、"),
            None => (rest, ""),
        };
        Some(format!("{kept}配列 {} の大きさを決め直す", names(rest)?.join("、")))
    }

    /// 決まった形の文。
    fn special(&self, text: &str) -> Option<String> {
        let rest_of = |word: &str| keyword(text, word).map(str::trim);
        let first = |rest: &str| {
            let mut reader = Reader::new(rest)?;
            let args = reader.arguments()?;
            reader.is_done().then(|| self.value(&args[0].1)).filter(|said| !said.is_empty())
        };
        if let Some(rest) = rest_of("MsgBox") {
            return Some(format!("{} を画面に表示する", first(rest)?));
        }
        if let Some(rest) = keywords(text, "Debug").and_then(|rest| rest.strip_prefix(".Print")) {
            return Some(format!("開発用の窓に {} を書き出す", first(rest)?));
        }
        if let Some(rest) = rest_of("Kill") {
            return Some(format!("ファイル {} を消す", first(rest)?));
        }
        if let Some(rest) = rest_of("MkDir") {
            return Some(format!("フォルダ {} を作る", first(rest)?));
        }
        if let Some(rest) = rest_of("Unload") {
            return Some(format!("フォーム {rest} を閉じる"));
        }
        if let Some(rest) = rest_of("Close").filter(|rest| rest.is_empty() || rest.starts_with('#'))
        {
            return Some(if rest.is_empty() {
                "開いているファイルを閉じる".to_owned()
            } else {
                format!("ファイル {rest} を閉じる")
            });
        }
        if let Some(rest) = rest_of("Open") {
            let (path, rest) = split_at_word(rest, "For")?;
            let (mode, number) = split_at_word(rest, "As")?;
            let how = match mode.split_whitespace().next()?.to_lowercase().as_str() {
                "input" => "読むために",
                "output" => "書くために",
                "append" => "書き足すために",
                _ => return None,
            };
            return Some(format!("ファイル {} を {how}開く（{number}）", first(path)?));
        }
        if let Some(rest) = keywords(text, "Line Input") {
            let (number, name) = rest.split_once(',')?;
            return Some(format!(
                "ファイル {} から 1 行読み、{} に入れる",
                number.trim(),
                name.trim()
            ));
        }
        match text.to_lowercase().as_str() {
            "doevents" => Some("ほかの処理に順番を譲る".to_owned()),
            "beep" => Some("音を鳴らす".to_owned()),
            "randomize" => Some("乱数を始める用意をする".to_owned()),
            "err.clear" => Some("エラーの記録を消す".to_owned()),
            _ => None,
        }
    }

    /// `対象.動作 …`
    fn act(&self, text: &str) -> Option<String> {
        let mut reader = Reader::new(text)?;
        let head = reader.postfix()?;
        let args = if reader.is_done() { Vec::new() } else { reader.arguments()? };
        reader.is_done().then_some(())?;
        // `Workbooks.Open(…)` のように、かっこを付けた形も受ける。
        let (member, args) = match head.node {
            Node::Call(of, inner) if args.is_empty() => (of.node, inner),
            node => (node, args),
        };
        let Node::Member(of, name) = member else { return None };
        let word = of.as_ref().map_or(String::new(), |of| of.text.to_lowercase());
        let name = name.to_lowercase();
        let argument = |key: &str, at: usize| {
            let named =
                args.iter().find(|(n, _)| n.as_ref().is_some_and(|n| n.eq_ignore_ascii_case(key)));
            let found = named.or_else(|| args.get(at).filter(|(name, _)| name.is_none()));
            found.map(|(_, arg)| self.value(arg)).filter(|said| !said.is_empty())
        };
        match (word.as_str(), name.as_str()) {
            ("workbooks", "open") => {
                return Some(format!("ブック {} を開く", argument("Filename", 0)?));
            }
            ("workbooks", "add") => return Some("新しいブックを作る".to_owned()),
            ("worksheets" | "sheets", "add") => return Some("新しいシートを足す".to_owned()),
            ("application", "quit") => return Some("Excel を終わる".to_owned()),
            ("application", "calculate") => return Some("数式を計算し直す".to_owned()),
            ("application", "wait") => return Some(format!("{} まで待つ", argument("Time", 0)?)),
            _ => {}
        }
        let of = self.owner(of.as_deref())?;
        let said = match (name.as_str(), args.is_empty()) {
            ("select", _) => format!("{of} を選ぶ"),
            ("activate", true) => format!("{of} を前に出す"),
            ("clear", true) => format!("{of} の内容と書式を消す"),
            ("clearcontents", true) => format!("{of} の内容を消す"),
            ("clearformats", true) => format!("{of} の書式を消す"),
            ("copy", true) => format!("{of} をコピーする"),
            ("copy", false) => match argument("Destination", 0) {
                Some(to)
                    if args.iter().all(|(n, _)| {
                        n.as_ref().is_none_or(|n| n.eq_ignore_ascii_case("Destination"))
                    }) =>
                {
                    format!("{of} を {to} にコピーする")
                }
                _ => return None,
            },
            ("cut", true) => format!("{of} を切り取る"),
            ("paste", true) => format!("{of} に貼り付ける"),
            ("delete", _) => format!("{of} を削除する"),
            ("insert", _) => format!("{of} の所に挿入する"),
            ("autofit", true) => format!("{of} の幅や高さを内容に合わせる"),
            ("merge", true) => format!("{of} を結合する"),
            ("unmerge", true) => format!("{of} の結合を解く"),
            ("save", true) => format!("{of} を保存する"),
            ("saveas", false) => format!("{of} を {} に保存する", argument("Filename", 0)?),
            ("close", _) => format!("{of} を閉じる"),
            ("show", true) => format!("{of} を表示する"),
            ("hide", true) => format!("{of} を隠す"),
            ("protect", true) => format!("{of} を保護する"),
            ("unprotect", true) => format!("{of} の保護を解く"),
            ("printout", true) => format!("{of} を印刷する"),
            ("calculate", true) => format!("{of} を計算し直す"),
            _ => return None,
        };
        Some(said)
    }
}

/// 宣言の中の名前。型や初めの値は省く。
fn names(text: &str) -> Option<Vec<String>> {
    let (mut depth, mut from, mut parts) = (0, 0, Vec::new());
    for (at, c) in outside_strings(text) {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[from..]);
    let first = |part: &str| {
        let part = part.trim();
        let part = keyword(part, "WithEvents").unwrap_or(part).trim_start();
        let end = part.find(|c| !is_word(c)).unwrap_or(part.len());
        (end > 0).then(|| part[..end].to_owned())
    };
    parts.into_iter().map(first).collect()
}

fn listed(parts: &[String]) -> String {
    let mut said = parts.join(" と ");
    said.push(' ');
    said
}

/// 日本語どうしの間の空白を除き、日本語と英数字の間には空ける。「」の中には触れない。
pub fn tidy(text: &str) -> String {
    let wide = |c: char| !c.is_ascii() && !"×÷".contains(c);
    let stop = |c: char| "、。（）「」".contains(c);
    let word = |c: char| wide(c) || c.is_ascii_alphanumeric();
    let mut out = String::with_capacity(text.len());
    let (mut quoted, mut last, mut space) = (0_usize, None, false);
    for c in text.chars() {
        if quoted == 0 && c == ' ' {
            space = true;
            continue;
        }
        if let Some(last) = last.filter(|_| quoted == 0) {
            let mixed = wide(last) != wide(c) && !stop(last) && !stop(c);
            let english = !wide(last) && !wide(c);
            if mixed && (space || word(last) && word(c)) || english && space {
                out.push(' ');
            }
        }
        space = false;
        match c {
            '「' => quoted += 1,
            '」' => quoted = quoted.saturating_sub(1),
            _ => {}
        }
        out.push(c);
        last = Some(c);
    }
    out
}

/// `A1`・`A1:B3`・`A:A`・`1:1`・`A1,C1` の形か。
fn is_address(text: &str) -> bool {
    !text.is_empty()
        && text.split([',', ':']).all(|part| {
            let part = part.trim().replace('$', "");
            let letters = part.bytes().take_while(u8::is_ascii_alphabetic).count();
            let digits = part.len() - letters;
            letters <= 3
                && letters + digits > 0
                && (letters + digits > letters || text.contains(':'))
                && part.bytes().skip(letters).all(|b| b.is_ascii_digit())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn say(text: &str) -> Option<String> {
        let procedures = HashSet::from(["集計".to_owned(), "tax".to_owned()]);
        Context { procedures: &procedures, with: Some("セル B2".to_owned()) }
            .statement(text)
            .text
            .map(|said| tidy(&said))
    }

    fn when(text: &str) -> Option<String> {
        Context { procedures: &HashSet::new(), with: None }.condition(text).map(|said| tidy(&said))
    }

    #[test]
    fn common_statements_are_explained() {
        let mut wrong = Vec::new();
        for (code, said) in [
            ("Range(\"A1\").Value = 1", "セル A1 に 1 を入れる"),
            ("Range(\"A1\") = \"合計\"", "セル A1 に「合計」を入れる"),
            (
                "Worksheets(\"売上\").Cells(i, 2).Value = x",
                "シート「売上」の i 行目、2 列目のセルに x を入れる",
            ),
            ("i = i + 1", "i を 1 増やす"),
            ("Dim a As Long, b(1 To 3) As String", "使う変数 a、b を用意する"),
            (
                "Set ws = ThisWorkbook.Worksheets(1)",
                "ws でこのブックの 1 番目のシートを指すようにする",
            ),
            (".Font.Bold = True", "セル B2 の文字を太字にする"),
            ("Application.ScreenUpdating = False", "画面の更新を止める"),
            ("MsgBox \"完了\", vbInformation", "「完了」を画面に表示する"),
            ("MsgBox \"計\" & x", "「計」と x をつなげた文字を画面に表示する"),
            ("Call 集計(1, 2)", "手続き「集計」を呼び出す"),
            ("集計 1, 2", "手続き「集計」を呼び出す"),
            ("y = Tax(x)", "手続き「Tax」を呼び出し、結果を y に入れる"),
            (
                "Range(\"A1:B2\").Copy Destination:=Range(\"D1\")",
                "セル A1:B2 をセル D1 にコピーする",
            ),
            ("Workbooks.Open Filename:=p", "ブック p を開く"),
            (
                "last = Cells(Rows.Count, 1).End(xlUp).Row",
                "last に 1 列目の一番下のセルから上へたどった、データの端のセルの行番号を入れる",
            ),
        ] {
            if say(code).as_deref() != Some(said) {
                wrong.push((code, say(code)));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn unknown_statements_are_not_guessed() {
        for code in [
            "obj.DoIt 1",
            "Foo",
            "x = = 1",
            "ActiveSheet.Shapes.AddShape 1, 2, 3",
            "LSet a = b",
            "\"",
            "x = New Collection",
        ] {
            assert_eq!(say(code), None, "{code}");
        }
        let deep = format!("x = {}1{}", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(say(&deep), None);
    }

    #[test]
    fn conditions_are_explained() {
        let mut wrong = Vec::new();
        for (code, said) in [
            ("a > 0 And b = \"\"", "a が 0 より大きい、かつ b が空"),
            ("Not ws Is Nothing", "ws がある"),
            ("(a = 1 Or b = 2) And c", "（a が 1 と同じ、または b が 2 と同じ）、かつ c が True"),
            ("Not IsNumeric(x)", "x が数値ではない"),
            ("x And 3 > 1", "x が True、かつ 3 が 1 より大きい"),
        ] {
            if when(code).as_deref() != Some(said) {
                wrong.push((code, when(code)));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert_eq!(when("a Mod 2"), None);
    }

    #[test]
    fn loops_and_cases_are_explained() {
        let none = HashSet::new();
        let context = Context { procedures: &none, with: None };
        let counting = |text| tidy(&context.counting(text).unwrap());
        assert_eq!(counting("i = 1 To 10"), "i を 1 から 10 まで 1 ずつ増やしながらくり返す");
        assert_eq!(counting("i = n To 1 Step -1"), "i を n から 1 まで 1 ずつ減らしながらくり返す");
        assert_eq!(
            tidy(&context.each("ws In Worksheets").unwrap()),
            "すべてのシートを 1 つずつ ws に取り出して、くり返す"
        );
        let case = |text| tidy(&context.case("点", text).unwrap());
        assert_eq!(case("Is >= 80"), "点が 80 以上");
        assert_eq!(case("1 To 5, 9"), "点が 1 から 5 まで、または 9");
    }
}
