//! 数式の分解（N9）。部品ごとに、意味・参照しているセル・途中の値を木の形で並べる。

use formualizer::parse::parser::{BinaryOperator, ReferenceType, UnaryOperator};
use formualizer::{ASTNode, ASTNodeType};

use crate::address::Pos;
use crate::book::{Book, check_formula, tidy};
use crate::condition::eval_shape;
use crate::functions;
use crate::help;
use crate::layout::Area;
use crate::value::{Content, Value};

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

/// 新しい関数の頭に付く印を除いた名前。
fn plain_name(name: &str) -> &str {
    name.trim_start_matches("_xlfn.").trim_start_matches("_XLFN.").trim_start_matches("_xlws.")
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
}
