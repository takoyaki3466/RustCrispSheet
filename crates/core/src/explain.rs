//! 数式のエラーの説明（P7）。もとになったセルをたどり、原因の候補と直し方を日本語で示す。

use std::collections::HashSet;

use formualizer::parse::parser::{BinaryOperator, ReferenceType, parse};
use formualizer::{ASTNode, ASTNodeType};

use crate::address::Pos;
use crate::book::Book;
use crate::functions;
use crate::value::{Content, ErrorKind, Value, error_title};

#[derive(Clone, Debug, PartialEq)]
pub struct Explanation {
    pub kind: ErrorKind,
    /// エラーの意味を1文で。
    pub title: &'static str,
    /// 調べてわかった原因。わからなければ空。
    pub causes: Vec<String>,
    pub fix: &'static str,
    /// もとになったセル（シートの番号と場所）。選んだセル自身なら `None`。
    pub source: Option<(usize, Pos)>,
}

/// 範囲の中のエラーを探すときに見るセルの上限。画面を止めないため。
const SCAN_LIMIT: usize = 100_000;

/// エラーのセルを説明する。エラーでなければ `None`。
pub fn explain(book: &Book, sheet: usize, at: Pos) -> Option<Explanation> {
    let Value::Error(shown) = book.value(sheet, at) else { return None };
    let mut finder = Finder { book, seen: HashSet::new(), budget: SCAN_LIMIT };
    let (source, kind) = finder.origin((sheet, at), shown);
    let causes = causes(book, source, kind);
    Some(Explanation {
        kind,
        title: error_title(kind),
        causes,
        fix: fix(kind),
        source: (source != (sheet, at)).then_some(source),
    })
}

type Place = (usize, Pos);

struct Finder<'a> {
    book: &'a Book,
    seen: HashSet<Place>,
    budget: usize,
}

impl Finder<'_> {
    /// 参照先に同じ種類のエラーがある限り、さかのぼる。
    fn origin(&mut self, mut place: Place, kind: ErrorKind) -> (Place, ErrorKind) {
        // 循環では、どのセルも原因なので、たどらない。
        if kind == ErrorKind::Circ {
            return (place, kind);
        }
        loop {
            self.seen.insert(place);
            let Some(next) = self.failing_input(place, kind) else { return (place, kind) };
            place = next;
        }
    }

    fn failing_input(&mut self, place: Place, kind: ErrorKind) -> Option<Place> {
        let tree = formula(self.book, place)?;
        let mut references = Vec::new();
        passing(&tree, &mut references);
        for reference in references {
            for found in cells(self.book, place.0, reference) {
                self.budget = self.budget.checked_sub(1)?;
                if self.book.value(found.0, found.1) == Value::Error(kind)
                    && !self.seen.contains(&found)
                {
                    return Some(found);
                }
            }
        }
        None
    }
}

/// エラーをそのまま伝える参照だけを集める。`COUNT` や `IFERROR` の中で消えるものは除く。
fn passing<'a>(node: &'a ASTNode, found: &mut Vec<&'a ReferenceType>) {
    match &node.node_type {
        ASTNodeType::Reference { reference, .. } => found.push(reference),
        ASTNodeType::UnaryOp { expr, .. } => passing(expr, found),
        ASTNodeType::BinaryOp { left, right, .. } => {
            passing(left, found);
            passing(right, found);
        }
        ASTNodeType::Function { name, args } => {
            let name = name.to_ascii_uppercase();
            let hidden = match name.trim_start_matches("_XLFN.") {
                "IFERROR" | "IFNA" => 1,
                "COUNT" | "COUNTA" | "COUNTBLANK" | "COUNTIF" | "COUNTIFS" | "ERROR.TYPE"
                | "AGGREGATE" | "TYPE" | "ROW" | "ROWS" | "COLUMN" | "COLUMNS" => usize::MAX,
                name if name.starts_with("IS") => usize::MAX,
                _ => 0,
            };
            args.iter().skip(hidden).for_each(|arg| passing(arg, found));
        }
        ASTNodeType::Call { callee, args } => {
            passing(callee, found);
            args.iter().for_each(|arg| passing(arg, found));
        }
        ASTNodeType::Array(rows) => rows.iter().flatten().for_each(|item| passing(item, found)),
        ASTNodeType::Literal(_) | ASTNodeType::Omitted => {}
    }
}

fn formula(book: &Book, (sheet, at): Place) -> Option<ASTNode> {
    match book.cell(sheet, at).content {
        Content::Formula(text) => parse(&text).ok(),
        _ => None,
    }
}

/// 参照が指すセル。範囲は、使っている大きさで切る。
fn cells(book: &Book, home: usize, reference: &ReferenceType) -> Box<dyn Iterator<Item = Place>> {
    let find = |name: &Option<String>| match name {
        Some(name) => book.sheet_index(name),
        None => Some(home),
    };
    match reference {
        ReferenceType::Cell { sheet, row, col, .. } => {
            let at = Pos::new(*row, *col);
            Box::new(find(sheet).map(|sheet| (sheet, at)).into_iter())
        }
        ReferenceType::Range { sheet, start_row, start_col, end_row, end_col, .. } => {
            let Some(sheet) = find(sheet) else { return Box::new(std::iter::empty()) };
            let (rows, columns) = book.size(sheet);
            let rows = start_row.unwrap_or(1)..=end_row.unwrap_or(rows).min(rows);
            let columns = start_col.unwrap_or(1)..=end_col.unwrap_or(columns).min(columns);
            Box::new(rows.flat_map(move |row| {
                columns.clone().map(move |column| (sheet, Pos { row, column }))
            }))
        }
        _ => Box::new(std::iter::empty()),
    }
}

fn causes(book: &Book, place: Place, kind: ErrorKind) -> Vec<String> {
    let Some(tree) = formula(book, place) else {
        return vec![format!("{} に、エラーの値がそのまま入っています", place.1)];
    };
    let mut found = Vec::new();
    walk(&tree, &mut |node| {
        let cause = match kind {
            ErrorKind::Div => division(book, place.0, node),
            ErrorKind::Name => unknown_name(node),
            ErrorKind::Value => text_in_arithmetic(book, place.0, node),
            ErrorKind::Na => lookup(book, place.0, node),
            _ => None,
        };
        found.extend(cause);
    });
    if kind == ErrorKind::Circ {
        found.extend(cycle(book, place));
    }
    if kind == ErrorKind::Ref {
        let text = book.cell(place.0, place.1).content;
        if matches!(text, Content::Formula(text) if text.contains("#REF!")) {
            found.push("参照していた行・列・シートが削除されました".to_owned());
        }
    }
    let mut seen = HashSet::new();
    found.retain(|cause| seen.insert(cause.clone()));
    found
}

pub(crate) fn walk(node: &ASTNode, visit: &mut impl FnMut(&ASTNode)) {
    visit(node);
    match &node.node_type {
        ASTNodeType::UnaryOp { expr, .. } => walk(expr, visit),
        ASTNodeType::BinaryOp { left, right, .. } => {
            walk(left, visit);
            walk(right, visit);
        }
        ASTNodeType::Function { args, .. } => args.iter().for_each(|arg| walk(arg, visit)),
        ASTNodeType::Call { callee, args } => {
            walk(callee, visit);
            args.iter().for_each(|arg| walk(arg, visit));
        }
        ASTNodeType::Array(rows) => rows.iter().flatten().for_each(|item| walk(item, visit)),
        ASTNodeType::Literal(_) | ASTNodeType::Reference { .. } | ASTNodeType::Omitted => {}
    }
}

/// 1つのセルへの参照と、数式の中での書き方。
fn single(book: &Book, home: usize, node: &ASTNode) -> Option<(String, Value)> {
    let ASTNodeType::Reference { original, reference } = &node.node_type else { return None };
    if !matches!(reference, ReferenceType::Cell { .. }) {
        return None;
    }
    let (sheet, at) = cells(book, home, reference).next()?;
    Some((original.clone(), book.value(sheet, at)))
}

fn division(book: &Book, home: usize, node: &ASTNode) -> Option<String> {
    match &node.node_type {
        ASTNodeType::BinaryOp { op: BinaryOperator::Divide, right, .. } => {
            if let ASTNodeType::Literal(value) = &right.node_type {
                return (Value::from(value.clone()) == Value::Number(0.))
                    .then(|| "数式の中で 0 で割っています".to_owned());
            }
            match single(book, home, right)? {
                (name, Value::Empty) => Some(format!("割る数の {name} が空です")),
                (name, Value::Number(0.)) => Some(format!("割る数の {name} が 0 です")),
                _ => None,
            }
        }
        ASTNodeType::Function { name, .. } if name.to_ascii_uppercase().starts_with("AVERAGE") => {
            Some("平均する範囲に、数値が1つもない可能性があります".to_owned())
        }
        _ => None,
    }
}

fn unknown_name(node: &ASTNode) -> Option<String> {
    match &node.node_type {
        ASTNodeType::Function { name, .. } => {
            let name = name.trim_start_matches("_xlfn.");
            if functions::exists(name) {
                return None;
            }
            Some(match functions::similar(name) {
                Some(near) => {
                    format!("関数 {name} はありません。{near} の打ち間違いかもしれません")
                }
                None => format!("関数 {name} はありません"),
            })
        }
        ASTNodeType::Reference { original, reference: ReferenceType::NamedRange(_) } => Some(
            format!("「{original}」という名前はありません。文字なら \"{original}\" と囲みます"),
        ),
        _ => None,
    }
}

fn text_in_arithmetic(book: &Book, home: usize, node: &ASTNode) -> Option<String> {
    use BinaryOperator::{Add, Divide, Multiply, Power, Subtract};
    let ASTNodeType::BinaryOp { op: Add | Subtract | Multiply | Divide | Power, left, right } =
        &node.node_type
    else {
        return None;
    };
    let causes: Vec<_> = [left, right]
        .into_iter()
        .filter_map(|side| match (&side.node_type, single(book, home, side)) {
            (_, Some((name, Value::Text(text)))) if text.trim().parse::<f64>().is_err() => {
                Some(format!("{name} は文字「{}」です", shorten(&text)))
            }
            (ASTNodeType::Literal(value), _) => match Value::from(value.clone()) {
                Value::Text(text) if text.trim().parse::<f64>().is_err() => {
                    Some(format!("文字「{}」を計算に使っています", shorten(&text)))
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    (!causes.is_empty()).then(|| causes.join("。"))
}

fn shorten(text: &str) -> String {
    const LONGEST: usize = 20;
    if text.chars().count() <= LONGEST {
        text.to_owned()
    } else {
        text.chars().take(LONGEST).chain(['…']).collect()
    }
}

/// 探す値と表の側で、数値と文字が食い違っていないかを見る。
fn lookup(book: &Book, home: usize, node: &ASTNode) -> Option<String> {
    let ASTNodeType::Function { name, args } = &node.node_type else { return None };
    let name = name.to_ascii_uppercase();
    let name = name.trim_start_matches("_XLFN.");
    if !matches!(name, "VLOOKUP" | "HLOOKUP" | "XLOOKUP" | "MATCH" | "XMATCH" | "LOOKUP") {
        return None;
    }
    let [wanted, table, ..] = args.as_slice() else { return None };
    let wanted = match &wanted.node_type {
        ASTNodeType::Literal(value) => Value::from(value.clone()),
        _ => single(book, home, wanted)?.1,
    };
    if wanted == Value::Empty {
        return Some("探す値のセルが空です".to_owned());
    }
    let ASTNodeType::Reference { reference, .. } = &table.node_type else { return None };
    let mut places = cells(book, home, reference).peekable();
    let first = places.peek().copied()?;
    let line = places
        .take(SCAN_LIMIT)
        .filter(|(_, at)| match name {
            "VLOOKUP" => at.column == first.1.column,
            "HLOOKUP" => at.row == first.1.row,
            _ => true,
        })
        .map(|(sheet, at)| (at, book.value(sheet, at)));
    let mut near = None;
    for (at, value) in line {
        let same = match (&wanted, &value) {
            (Value::Text(a), Value::Text(b)) => a.to_lowercase() == b.to_lowercase(),
            _ => wanted == value,
        };
        if same {
            // この検索は見つかっている。原因はほかにある。
            return None;
        }
        if near.is_some() {
            continue;
        }
        match (&wanted, &value) {
            (Value::Number(number), Value::Text(text)) if text.trim().parse() == Ok(*number) => {
                near = Some(format!(
                    "探す値は数値の {number} ですが、{at} の「{}」は文字です",
                    shorten(text)
                ));
            }
            (Value::Text(text), Value::Number(number)) if text.trim().parse() == Ok(*number) => {
                near = Some(format!(
                    "探す値は文字の「{}」ですが、{at} の {number} は数値です",
                    shorten(text)
                ));
            }
            (Value::Text(a), Value::Text(b)) if a != b && a.trim() == b.trim() => {
                near = Some(format!("{at} の「{}」とは、前後の空白が違います", shorten(b)));
            }
            _ => {}
        }
    }
    near.or_else(|| Some(format!("「{}」が、探す範囲にありません", shorten(&wanted.to_string()))))
}

/// 自分に戻ってくる道すじを1つ見つける。
fn cycle(book: &Book, start: Place) -> Option<String> {
    let mut path = vec![start];
    let mut seen = HashSet::from([start]);
    let mut waiting = vec![inputs(book, start)];
    let mut budget = SCAN_LIMIT;
    while let Some(next) = waiting.last_mut() {
        budget = budget.checked_sub(1)?;
        match next.pop() {
            Some(place) if place == start => {
                let names: Vec<_> =
                    path.iter().chain([&start]).map(|place| name(book, start.0, *place)).collect();
                return Some(format!("{} の順に参照し、元に戻っています", names.join(" → ")));
            }
            Some(place) if seen.insert(place) => {
                path.push(place);
                waiting.push(inputs(book, place));
            }
            Some(_) => {}
            None => {
                waiting.pop();
                path.pop();
            }
        }
    }
    None
}

/// 数式の参照先のうち、循環のエラーになっているもの。
fn inputs(book: &Book, place: Place) -> Vec<Place> {
    let Some(tree) = formula(book, place) else { return Vec::new() };
    tree.get_dependencies()
        .into_iter()
        .flat_map(|reference| cells(book, place.0, reference))
        .take(SCAN_LIMIT)
        .filter(|(sheet, at)| book.value(*sheet, *at) == Value::Error(ErrorKind::Circ))
        .collect()
}

fn name(book: &Book, home: usize, (sheet, at): Place) -> String {
    match book.sheet_names().nth(sheet) {
        Some(name) if sheet != home => format!("{name} の {at}"),
        _ => at.to_string(),
    }
}

fn fix(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Div => "割る数に 0 以外を入れるか、IFERROR で別の値を出します",
        ErrorKind::Name => "関数と名前のつづりを確かめます。文字は \" で囲みます",
        ErrorKind::Value => "計算に使うセルを数値に直します",
        ErrorKind::Ref => "元に戻すか、参照先を選び直します",
        ErrorKind::Na => "探す値と範囲を確かめるか、IFNA で別の値を出します",
        ErrorKind::Num => "負の数の平方根や、大きすぎる数がないかを確かめます",
        ErrorKind::Null => "範囲と範囲の間の空白を、「,」か「:」に直します",
        ErrorKind::Spill => "結果が広がる先のセルを空にします",
        ErrorKind::Calc => "条件に合うものがないときの値を、数式に加えます",
        ErrorKind::Circ => "どれか1つのセルの参照先を変え、循環を切ります",
        ErrorKind::NImpl => "ほかの関数で書き直します",
        ErrorKind::Cancelled => "もう一度計算します",
        _ => "数式を確かめます",
    }
}
