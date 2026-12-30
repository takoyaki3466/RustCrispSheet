//! 数式の分解（N9）。部品ごとに、意味・参照しているセル・途中の値を木の形で並べる。

use formualizer::parse::parser::{BinaryOperator, ReferenceType, UnaryOperator};
use formualizer::{ASTNode, ASTNodeType};

use crate::address::Pos;
use crate::book::{Book, check_formula, refers_to_itself, tidy};
use crate::condition::eval_shape;
use crate::functions;
use crate::help;
use crate::layout::Area;
use crate::unfold::{Unfolded, plain_name};
use crate::value::{Content, ErrorKind, Value};

/// 見せる部品の数の上限。
const MAX_PARTS: usize = 300;
/// 途中の値を求めるために読むセルの、合計の上限。画面を止めないため。
const MAX_CELLS: u64 = 50_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub depth: usize,
    /// 部品の、数式での書き方。頭の `=` は付けない。
    pub code: String,
    /// 上の関数の、何という引数か。
    pub role: Option<&'static str>,
    /// 部品のはたらき。
    pub meaning: String,
    pub result: Outcome,
    /// 参照しているセル。
    pub area: Option<(usize, Area)>,
}

/// 途中の値。
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    One(Value),
    /// 行と列の数と、左上の値。
    Many(usize, usize, Value),
    /// 単独では決まらないか、求めるのに時間がかかる。
    Unknown,
}

/// 分解した数式。数式でなければ `None`。
pub fn break_down(book: &Book, sheet: usize, at: Pos) -> Option<Vec<Part>> {
    let Content::Formula(text) = book.cell(sheet, at).content else { return None };
    let tree = check_formula(&text).ok()?;
    let mut reader = Reader { book, home: (sheet, at), left: MAX_CELLS, parts: Vec::new() };
    reader.read(&tree, 0, None, false);
    // 全体の値は、セルに出ているものと必ず同じにする。
    if let Some(whole) = reader.parts.first_mut() {
        whole.result = Outcome::One(book.value(sheet, at));
    }
    Some(reader.parts)
}

struct Reader<'a> {
    book: &'a Book,
    home: (usize, Pos),
    left: u64,
    parts: Vec<Part>,
}

impl Reader<'_> {
    /// `bound` は、`LET` や `LAMBDA` の中で、名前の値が決まっていないとき。
    fn read(&mut self, node: &ASTNode, depth: usize, role: Option<&'static str>, bound: bool) {
        if self.parts.len() == MAX_PARTS {
            return;
        }
        let area = self.area(node);
        let part = Part {
            depth,
            code: tidy(&formualizer::parse::canonical_formula(node))
                .trim_start_matches('=')
                .to_owned(),
            role,
            meaning: self.meaning(node, area),
            result: if depth == 0 || bound { Outcome::Unknown } else { self.result(node) },
            area,
        };
        self.parts.push(part);
        match &node.node_type {
            ASTNodeType::UnaryOp { expr, .. } => self.read(expr, depth + 1, None, bound),
            ASTNodeType::BinaryOp { left, right, .. } => {
                self.read(left, depth + 1, None, bound);
                self.read(right, depth + 1, None, bound);
            }
            ASTNodeType::Function { name, args } => {
                let found = help::find(plain_name(name));
                let names: Vec<_> = found.iter().flat_map(|help| help.arguments()).collect();
                let bound = bound || matches!(plain_name(name), "LET" | "LAMBDA");
                for (index, arg) in args.iter().enumerate() {
                    if matches!(arg.node_type, ASTNodeType::Omitted) {
                        continue;
                    }
                    let place = found.and_then(|help| help.argument_at(index));
                    self.read(arg, depth + 1, place.map(|at| names[at].name), bound);
                }
            }
            ASTNodeType::Call { callee, args } => {
                self.read(callee, depth + 1, None, true);
                args.iter().for_each(|arg| self.read(arg, depth + 1, None, bound));
            }
            ASTNodeType::Array(_)
            | ASTNodeType::Literal(_)
            | ASTNodeType::Reference { .. }
            | ASTNodeType::Omitted => {}
        }
    }

    fn area(&self, node: &ASTNode) -> Option<(usize, Area)> {
        let ASTNodeType::Reference { reference, .. } = &node.node_type else { return None };
        let find = |name: &Option<String>| match name {
            Some(name) => self.book.sheet_index(name),
            None => Some(self.home.0),
        };
        match reference {
            ReferenceType::Cell { sheet, row, col, .. } => {
                Some((find(sheet)?, Area::cell(Pos::new(*row, *col))))
            }
            ReferenceType::Range { sheet, start_row, start_col, end_row, end_col, .. } => {
                let sheet = find(sheet)?;
                let (rows, columns) = self.book.size(sheet);
                let first = Pos::new(start_row.unwrap_or(1), start_col.unwrap_or(1));
                let last = Pos::new(
                    end_row.unwrap_or(rows.max(first.row)),
                    end_col.unwrap_or(columns.max(first.column)),
                );
                Some((sheet, Area { first, last }))
            }
            _ => None,
        }
    }

    fn meaning(&self, node: &ASTNode, area: Option<(usize, Area)>) -> String {
        let said = match &node.node_type {
            ASTNodeType::Function { name, .. } => {
                let found = help::find(plain_name(name));
                return found.map_or("関数", |help| help.summary).to_owned();
            }
            ASTNodeType::BinaryOp { op, .. } => match op {
                BinaryOperator::Add => "足す",
                BinaryOperator::Subtract => "引く",
                BinaryOperator::Multiply => "掛ける",
                BinaryOperator::Divide => "割る",
                BinaryOperator::Power => "べき乗",
                BinaryOperator::Concat => "文字をつなぐ",
                BinaryOperator::Equal => "等しいか",
                BinaryOperator::NotEqual => "違うか",
                BinaryOperator::Less => "左が小さいか",
                BinaryOperator::Greater => "左が大きいか",
                BinaryOperator::LessEqual => "左が右以下か",
                BinaryOperator::GreaterEqual => "左が右以上か",
                BinaryOperator::Range => "ここからここまでの範囲",
                BinaryOperator::Union => "範囲を合わせる",
                BinaryOperator::Intersection => "範囲の重なり",
                _ => "計算",
            },
            ASTNodeType::UnaryOp { op, .. } => match op {
                UnaryOperator::Plus => "そのまま",
                UnaryOperator::Minus => "正と負を逆にする",
                UnaryOperator::Percent => "100 で割る",
                _ => "配列の扱いを決める",
            },
            ASTNodeType::Literal(value) => match Value::from(value.clone()) {
                Value::Number(_) => "数値",
                Value::Text(_) => "文字",
                Value::Bool(_) => "TRUE か FALSE",
                Value::Error(_) => "エラーの値",
                Value::Empty => "空",
            },
            ASTNodeType::Reference { reference, .. } => match (area, reference) {
                (Some((_, area)), _) if area.first == area.last => "セル",
                (Some(_), _) => "範囲",
                (_, ReferenceType::NamedRange(_)) => "名前",
                (_, ReferenceType::Table(_)) => "テーブル",
                (_, ReferenceType::External(_)) => "ほかのブック",
                _ => "参照",
            },
            ASTNodeType::Array(_) => "値の並び",
            ASTNodeType::Call { .. } => "作った関数を使う",
            ASTNodeType::Omitted => "省略",
        };
        said.to_owned()
    }

    fn result(&mut self, node: &ASTNode) -> Outcome {
        // 打ったままの値は、見れば分かる。
        if matches!(node.node_type, ASTNodeType::Literal(_) | ASTNodeType::Omitted) {
            return Outcome::Unknown;
        }
        let (mut cells, mut sure) = (1_u64, true);
        crate::explain::walk(node, &mut |inner| match &inner.node_type {
            ASTNodeType::Reference { .. } => {
                if let Some((_, area)) = self.area(inner) {
                    let (rows, columns) =
                        (area.last.row - area.first.row, area.last.column - area.first.column);
                    cells = cells.saturating_add((u64::from(rows) + 1) * (u64::from(columns) + 1));
                }
            }
            // 計算のたびに変わる値は、セルの値と食い違う。
            ASTNodeType::Function { name, .. } => {
                sure &= !matches!(plain_name(name), "RAND" | "RANDBETWEEN" | "RANDARRAY")
                    && functions::exists(plain_name(name));
            }
            _ => {}
        });
        // 範囲そのものは、大きさだけで足りる。
        if let Some((sheet, area)) = self.area(node)
            && area.first != area.last
        {
            let rows = (area.last.row - area.first.row + 1) as usize;
            let columns = (area.last.column - area.first.column + 1) as usize;
            return Outcome::Many(rows, columns, self.book.value(sheet, area.first));
        }
        let Some(left) = self.left.checked_sub(cells).filter(|_| sure) else {
            return Outcome::Unknown;
        };
        self.left = left;
        let (sheet, at) = self.home;
        let (rows, columns, value) = eval_shape(self.book, sheet, node, at);
        if rows * columns > 1 { Outcome::Many(rows, columns, value) } else { Outcome::One(value) }
    }
}

/// 広げた数式の部品の、いまの値（R2）。
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    /// 値が決まらないか、見れば分かる。
    Nothing,
    Value(Value),
    /// 行と列の数。
    Size(usize, usize),
    /// 比べた2つの値と、合うか。
    Compared(Value, &'static str, Value, bool),
    /// 選ばれた枝の、打ったままの値。
    Used,
}

/// 部品（`Unfolded::parts`）ごとの、いまの値と、使われなかったか。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Told {
    pub shown: Vec<Shown>,
    pub unused: Vec<bool>,
}

/// 打っている数式の、部品ごとの値を求める。数式が読めないか、`stop` が真になれば `None`。
/// `at` は数式を入れるセル。ブックには書き込まない。
pub fn tell(
    book: &Book,
    sheet: usize,
    at: Pos,
    text: &str,
    unfolded: &Unfolded,
    stop: impl Fn() -> bool,
) -> Option<Told> {
    check_formula(text).ok().filter(|_| text.starts_with('='))?;
    let mut reader = Reader { book, home: (sheet, at), left: MAX_CELLS, parts: Vec::new() };
    let mut told = Told::default();
    // 1つに決まった値。枝を選ぶのに使う。
    let mut known: Vec<Option<Value>> = Vec::new();
    for (index, part) in unfolded.parts.iter().enumerate() {
        if stop() {
            return None;
        }
        let mut choice = Choice::Unsure;
        let mut unused = false;
        if let Some((call, place)) = part.of {
            let call = &unfolded.calls[call];
            choice = choose(&call.name, &call.args, place, &known);
            unused = choice == Choice::Unused || told.unused[call.within];
        }
        told.unused.push(unused);
        if unused || part.bound || index >= MAX_PARTS {
            told.shown.push(Shown::Nothing);
            known.push(None);
            continue;
        }
        let (shown, value) = if index == 0 {
            reader.whole(text)
        } else {
            reader.tell(&text[part.range.clone()], choice == Choice::Used)
        };
        told.shown.push(shown);
        known.push(value);
    }
    Some(told)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Used,
    Unused,
    /// 枝ではないか、どちらになるか決まらない。
    Unsure,
}

/// 枝を選ぶ関数の `place` 番目の引数が使われるか。`known` には、前の引数までの値がある。
fn choose(name: &str, args: &[usize], place: usize, known: &[Option<Value>]) -> Choice {
    let value = |place: usize| args.get(place).and_then(|&part| known.get(part)?.as_ref());
    let truth = |place: usize| match value(place)? {
        Value::Bool(on) => Some(*on),
        Value::Number(number) => Some(*number != 0.),
        Value::Empty => Some(false),
        Value::Text(_) | Value::Error(_) => None,
    };
    let pick = |used: Option<bool>| match used {
        Some(true) => Choice::Used,
        Some(false) => Choice::Unused,
        None => Choice::Unsure,
    };
    // `places` を順に調べ、初めに合うものより前なら真。
    let none_before = |places: &mut dyn Iterator<Item = Option<bool>>| {
        for hit in places {
            match hit {
                Some(false) => {}
                Some(true) => return Some(false),
                None => return None,
            }
        }
        Some(true)
    };
    match (name, place) {
        ("IF", 1) => pick(truth(0)),
        ("IF", 2) => pick(truth(0).map(|on| !on)),
        ("IFS", 1..) => {
            let pair = place / 2;
            let first = none_before(&mut (0..pair).map(|pair| truth(pair * 2)));
            match first {
                Some(false) => Choice::Unused,
                // 順番が来た条件は、調べられる。
                Some(true) if place % 2 == 1 => pick(truth(place - 1)),
                _ => Choice::Unsure,
            }
        }
        ("IFERROR", 1) => pick(value(0).map(|value| matches!(value, Value::Error(_)))),
        ("IFNA", 1) => pick(value(0).map(|value| *value == Value::Error(ErrorKind::Na))),
        ("CHOOSE", 1..) => match value(0) {
            Some(Value::Number(number)) if *number >= 1. => {
                pick(Some(number.trunc() == place as f64))
            }
            _ => Choice::Unsure,
        },
        ("SWITCH", 1..) => {
            let hit = |case: usize| same(value(0)?, value(case)?);
            let is_default = place % 2 == 1 && place + 1 == args.len();
            let case = if place % 2 == 1 { place } else { place - 1 };
            match none_before(&mut (1..case).step_by(2).map(hit)) {
                Some(false) => Choice::Unused,
                Some(true) if is_default => Choice::Used,
                Some(true) if place.is_multiple_of(2) => pick(hit(case)),
                _ => Choice::Unsure,
            }
        }
        _ => Choice::Unsure,
    }
}

/// `SWITCH` の値が一致するか。空のセルは、数値とも文字とも比べられるので決めない。
fn same(a: &Value, b: &Value) -> Option<bool> {
    match (a, b) {
        (Value::Empty | Value::Error(_), _) | (_, Value::Empty | Value::Error(_)) => None,
        (Value::Text(a), Value::Text(b)) => Some(a.to_lowercase() == b.to_lowercase()),
        _ => Some(a == b),
    }
}

fn comparison(op: &BinaryOperator) -> Option<&'static str> {
    Some(match op {
        BinaryOperator::Equal => "=",
        BinaryOperator::NotEqual => "<>",
        BinaryOperator::Less => "<",
        BinaryOperator::Greater => ">",
        BinaryOperator::LessEqual => "<=",
        BinaryOperator::GreaterEqual => ">=",
        _ => return None,
    })
}

impl Reader<'_> {
    /// 数式の全体の値。
    fn whole(&mut self, text: &str) -> (Shown, Option<Value>) {
        let (sheet, at) = self.home;
        // 入れてある数式なら、セルに出ているものと必ず同じにする。
        if matches!(self.book.cell(sheet, at).content, Content::Formula(now) if now == text) {
            let value = self.book.value(sheet, at);
            return (Shown::Value(value.clone()), Some(value));
        }
        let name = self.book.sheet_names().nth(sheet).unwrap_or_default();
        if refers_to_itself(text, name, at).is_some() {
            return (Shown::Nothing, None);
        }
        self.tell(text.trim_start_matches('='), false)
    }

    fn tell(&mut self, code: &str, used: bool) -> (Shown, Option<Value>) {
        let Ok(tree) = check_formula(&format!("={code}")) else { return (Shown::Nothing, None) };
        if let ASTNodeType::Literal(value) = &tree.node_type {
            let shown = if used { Shown::Used } else { Shown::Nothing };
            return (shown, Some(Value::from(value.clone())));
        }
        match self.result(&tree) {
            Outcome::Unknown => (Shown::Nothing, None),
            Outcome::Many(rows, columns, _) => (Shown::Size(rows, columns), None),
            Outcome::One(value) => {
                let compared = self.compared(&tree, &value);
                (compared.unwrap_or_else(|| Shown::Value(value.clone())), Some(value))
            }
        }
    }

    fn compared(&mut self, tree: &ASTNode, value: &Value) -> Option<Shown> {
        let ASTNodeType::BinaryOp { op, left, right } = &tree.node_type else { return None };
        let (op, Value::Bool(on)) = (comparison(op)?, value) else { return None };
        let mut side = |node: &ASTNode| match &node.node_type {
            ASTNodeType::Literal(value) => Some(Value::from(value.clone())),
            _ => match self.result(node) {
                Outcome::One(value) => Some(value),
                _ => None,
            },
        };
        Some(Shown::Compared(side(left)?, op, side(right)?, *on))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(cells: &[(&str, &str)], at: &str) -> Vec<Part> {
        let mut book = Book::new();
        for (cell, text) in cells {
            book.type_text(0, Pos::parse(cell).unwrap(), text).unwrap();
        }
        break_down(&book, 0, Pos::parse(at).unwrap()).unwrap()
    }

    #[test]
    fn each_part_has_a_meaning_and_a_value() {
        let cells = [("A1", "2"), ("A2", "3"), ("B1", "=IF(SUM(A1:A2)>4,A1*10,\"小\")")];
        let found = parts(&cells, "B1");
        let shown: Vec<_> =
            found.iter().map(|p| (p.depth, p.code.as_str(), p.role, p.meaning.as_str())).collect();
        assert_eq!(shown[0].0, 0);
        assert_eq!(found[0].result, Outcome::One(Value::Number(20.)));
        assert_eq!((shown[1].0, shown[1].3), (1, "左が大きいか"));
        assert_eq!(found[1].result, Outcome::One(Value::Bool(true)));
        assert_eq!((shown[2].0, shown[2].1), (2, "SUM(A1:A2)"));
        assert_eq!(found[2].result, Outcome::One(Value::Number(5.)));
        assert_eq!(found[3].result, Outcome::Many(2, 1, Value::Number(2.)));
        assert_eq!(found[3].area.unwrap().1, Area::parse("A1:A2").unwrap());
        let times = found.iter().find(|p| p.code == "A1*10").unwrap();
        assert_eq!(times.result, Outcome::One(Value::Number(20.)));
        assert!(times.role.is_some());
        assert_eq!(found.last().unwrap().meaning, "文字");
    }

    #[test]
    fn unsure_values_are_left_out() {
        let found = parts(&[("A1", "=RAND()*2")], "A1");
        assert_eq!(found[1].result, Outcome::Unknown);
        let found = parts(&[("A1", "=LET(x,2,x*3)")], "A1");
        assert_eq!(found[0].result, Outcome::One(Value::Number(6.)));
        assert!(found[1..].iter().all(|p| p.result == Outcome::Unknown));
        let mut book = Book::new();
        book.type_text(0, Pos::new(1, 1), "1").unwrap();
        assert!(break_down(&book, 0, Pos::new(1, 1)).is_none());
    }

    #[test]
    fn errors_and_huge_ranges_are_safe() {
        let found = parts(&[("A1", "0"), ("B1", "=1/A1+SUM(C:E)")], "B1");
        assert!(matches!(found[1].result, Outcome::One(Value::Error(_))));
        assert_eq!(found[0].result, found[1].result);
        let long = format!("=SUM({}1)", "1+1,".repeat(200));
        assert_eq!(parts(&[("A1", &long)], "A1").len(), MAX_PARTS);
    }

    fn told(cells: &[(&str, &str)], text: &str) -> Option<Vec<(String, Shown, bool)>> {
        let mut book = Book::new();
        for (cell, text) in cells {
            book.type_text(0, Pos::parse(cell).unwrap(), text).unwrap();
        }
        let unfolded = crate::unfold::unfold(text, |_, _| false);
        let told = tell(&book, 0, Pos::new(9, 9), text, &unfolded, || false)?;
        assert_eq!(told.shown.len(), unfolded.parts.len());
        let parts = unfolded.parts.iter().map(|part| text[part.range.clone()].to_owned());
        Some(parts.zip(told.shown).zip(told.unused).map(|((a, b), c)| (a, b, c)).collect())
    }

    #[test]
    fn typed_formulas_show_values_and_unused_branches() {
        let cells = [("B2", "3200"), ("B3", "9000"), ("C2", "12"), ("C3", "8")];
        let text = "=IF(SUM(B2:B3)>10000,IF(COUNT(C2:C6)=5,\"達成\",\"入力不足\"),IF(1,2,3))";
        let found = told(&cells, text).unwrap();
        let of = |code: &str| found.iter().find(|(text, ..)| text == code).unwrap();
        let answer = Shown::Value(Value::Text("入力不足".to_owned()));
        assert_eq!((&found[0].1, found[0].2), (&answer, false));
        let number = Value::Number;
        assert_eq!(
            of("SUM(B2:B3)>10000").1,
            Shown::Compared(number(12200.), ">", number(10000.), true)
        );
        assert_eq!(of("COUNT(C2:C6)=5").1, Shown::Compared(number(2.), "=", number(5.), false));
        assert_eq!((&of("\"達成\"").1, of("\"達成\"").2), (&Shown::Nothing, true));
        assert_eq!((&of("\"入力不足\"").1, of("\"入力不足\"").2), (&Shown::Used, false));
        // 使われない枝の中も、すべて使われない。
        for code in ["IF(1,2,3)", "1", "2", "3"] {
            assert!(of(code).2, "{code}");
        }
    }

    #[test]
    fn every_branching_function_picks_its_branch() {
        for (text, unused) in [
            ("=IF(A1,1,2)", vec!["1"]),
            ("=IF(B1,1,2)", vec!["2"]),
            ("=IFS(A1=1,10,B1=1,20,TRUE,30)", vec!["10", "TRUE", "30"]),
            ("=IFERROR(1/A1,7)", vec![]),
            ("=IFERROR(1/B1,7)", vec!["7"]),
            ("=IFNA(1/A1,7)", vec!["7"]),
            ("=SWITCH(B1,5,50,1,60,70)", vec!["50", "70"]),
            ("=SWITCH(B1,5,50,6,60,70)", vec!["50", "60"]),
            ("=SWITCH(\"A\",\"a\",50,60)", vec!["60"]),
            ("=CHOOSE(2.9,10,20,30)", vec!["10", "30"]),
            // 決まらないときは、薄くしない。
            ("=IF(1/A1,1,2)", vec![]),
            ("=IF(RAND()>0.5,1,2)", vec![]),
            ("=LET(x,1,IF(x,1,2))", vec![]),
            ("=SUM(A1,2)", vec![]),
        ] {
            let found = told(&[("A1", "0"), ("B1", "1")], text).unwrap();
            let shown: Vec<_> = found
                .iter()
                .filter(|(.., unused)| *unused)
                .map(|(text, ..)| text.as_str())
                .collect();
            assert_eq!(shown, unused, "{text}");
        }
    }

    #[test]
    fn unreadable_stopped_and_circular_formulas_have_no_value() {
        assert_eq!(told(&[], "=IF(SUM(A1"), None);
        assert_eq!(told(&[], "text"), None);
        assert_eq!(told(&[], "=SUM(I9,1)").unwrap()[0].1, Shown::Nothing);
        let unfolded = crate::unfold::unfold("=SUM(1,2)", |_, _| false);
        let at = Pos::new(1, 1);
        assert_eq!(tell(&Book::new(), 0, at, "=SUM(1,2)", &unfolded, || true), None);
    }
}
