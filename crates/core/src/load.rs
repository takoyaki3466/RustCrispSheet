//! ファイルから読んだ内容で、ブックをまとめて作る。履歴は残さない。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use formualizer::common::LiteralValue;
use formualizer::eval::engine::named_range::{NameScope, NamedDefinition};
use formualizer::eval::reference::{CellRef, Coord, RangeRef};
use formualizer::parse::parser::ASTNodeType;
use formualizer::workbook::traits::CellData;
use formualizer::{ASTNode, ReferenceType};

use crate::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::{
    Book, Cell, EditError, Result, check_formula, check_sheet_name, has_space, same_name,
};
use crate::explain::walk;
use crate::functions;
use crate::input::ColumnKind;
use crate::layout::Area;
use crate::value::{Content, ErrorKind, Kept, Value};

#[derive(Clone, Debug, Default)]
pub struct SheetInput {
    pub name: String,
    /// 数式以外のセル。表示形式だけのセルも含む。
    pub cells: Vec<(Pos, Cell)>,
    pub formulas: Vec<FormulaInput>,
    pub kinds: Vec<(u32, ColumnKind)>,
}

#[derive(Clone, Debug)]
pub struct FormulaInput {
    pub at: Pos,
    /// 先頭の `=` を含む。
    pub text: String,
    /// ファイルに残っていた結果。計算できない数式では、これを見せる。
    pub value: Value,
    /// 結果が隣のセルへ広がってよい数式か。
    pub array: bool,
    /// 旧来の配列数式（Ctrl+Shift+Enter で入れたもの）の範囲。結果の大きさが違っても変わらない。
    pub fixed: Option<Area>,
    /// 広がった先に残っていた結果。計算できない数式では、値として残す。
    pub spread: Vec<(Pos, Value)>,
}

/// 範囲か値に付けた名前。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Name {
    pub name: String,
    /// その名前が使えるシート。`None` ならブック全体。
    pub scope: Option<usize>,
    pub target: Target,
    /// 対応していない内容の、書いてあるとおりの文字。
    pub raw: String,
    /// ファイルにあった名前の、初めの名前と、使えるシート。後から付けた名前では `None`。
    pub origin: Option<(String, Option<usize>)>,
    /// ファイルにあった内容から変えたか。
    pub edited: bool,
    /// `scope` と `target` のシートの番号と場所が、いつのものか（構造の変更の数）。
    pub since: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Target {
    Area(usize, Area),
    Value(Value),
    /// 計算には使えないもの。使っている数式は、結果のまま残す。
    #[default]
    Unsupported,
}

/// エンジンの区画の大きさ。
const CHUNK_ROWS: usize = 32 * 1024;

impl Book {
    /// 1枚のシートを、上の行から順に入れる。`next` は行を書き込み、終わりなら `false` を返す。
    /// 数式は受け取らない。
    pub fn load_rows(
        name: &str,
        columns: u32,
        mut next: impl FnMut(&mut Vec<Cell>) -> bool,
    ) -> Result<Self> {
        check_sheet_name(name)?;
        let mut book = Self::with_sheets([name.to_owned()])?;
        let mut cells = Vec::with_capacity(columns as usize);
        let mut row = Vec::with_capacity(columns as usize);
        let mut count = 0;
        let mut formats = Vec::new();
        let mut ingest = book.engine.engine_mut().begin_bulk_ingest_arrow();
        ingest.add_sheet(name, columns as usize, CHUNK_ROWS);
        while next(&mut cells) {
            count += 1;
            if count > MAX_ROWS || cells.len() > columns as usize || columns > MAX_COLUMNS {
                return Err(EditError::OutOfRange);
            }
            row.clear();
            for (column, cell) in cells.drain(..).enumerate() {
                if let Some(format) = cell.format {
                    formats.push((Pos::new(count, column as u32 + 1), format));
                }
                row.push(literal(cell.content));
            }
            row.resize(columns as usize, LiteralValue::Empty);
            ingest.append_row(name, &row)?;
        }
        ingest.finish()?;
        book.sheets[0].formats = formats.into_iter().collect();
        Ok(book)
    }

    pub fn load(sheets: Vec<SheetInput>, names: Vec<Name>) -> Result<Self> {
        for (index, sheet) in sheets.iter().enumerate() {
            check_sheet_name(&sheet.name)?;
            if sheets[..index].iter().any(|other| same_name(&other.name, &sheet.name)) {
                return Err(EditError::SheetName("同じ名前のシートがあります"));
            }
        }
        if sheets.is_empty() {
            return Err(EditError::NoSuchSheet);
        }
        let mut book = Self::with_sheets(sheets.iter().map(|sheet| sheet.name.clone()))?;
        for mut name in names {
            // エンジンが受け取れない名前（ほかの名前と紛れるものなど）は、計算に使わない。
            if book.define(&name).is_err() {
                name.target = Target::Unsupported;
            }
            Arc::make_mut(&mut book.names).push(name);
        }
        let mut loaded = Vec::new();
        for (index, sheet) in sheets.into_iter().enumerate() {
            let formulas = sheet.formulas.iter();
            let formulas = formulas.filter(|formula| !formula.array || formula.fixed.is_some());
            loaded.push(formulas.map(|formula| (formula.at, formula.clone())).collect());
            book.fill(index, sheet)?;
        }
        book.recalculate()?;
        book.keep_overflowing(loaded)?;
        Ok(book)
    }

    /// 決まった範囲に収まるはずの数式の結果が、違う大きさになったら、隣の値を隠したり消したりする。
    /// 計算をやめて、残っていた結果を見せる。
    fn keep_overflowing(&mut self, mut loaded: Vec<HashMap<Pos, FormulaInput>>) -> Result<()> {
        let mut changed = false;
        for (index, formulas) in loaded.iter_mut().enumerate() {
            let mut cells = Vec::new();
            let spilled = self.spill_areas(index);
            let misfits: Vec<Pos> = formulas
                .iter()
                .filter(|(at, formula)| {
                    if !self.sheets[index].formulas.contains(at) {
                        return false;
                    }
                    let wanted = formula.fixed.unwrap_or(Area::cell(**at));
                    let area = spilled.get(at).copied().unwrap_or(Area::cell(**at));
                    // `#SPILL!` は、ファイルには `#VALUE!` と書かれる。
                    let was_blocked =
                        matches!(formula.value, Value::Error(ErrorKind::Spill | ErrorKind::Value));
                    let blocked = self.value(index, **at) == Value::Error(ErrorKind::Spill);
                    area != wanted || (blocked && !was_blocked)
                })
                .map(|(at, _)| *at)
                .collect();
            for at in misfits {
                let Some(formula) = formulas.remove(&at) else { continue };
                let FormulaInput { text, value, spread, .. } = formula;
                let reason = "結果が決まった範囲に収まらない数式です".to_owned();
                let kept = Arc::new(Kept { text, value, reason, since: 0, home: index });
                let contents = spread.into_iter().map(|(at, value)| (at, value.into()));
                for (at, content) in contents.chain([(at, Content::Kept(kept))]) {
                    let format = self.sheets[index].formats.get(&at).cloned();
                    cells.push((at, Cell { content, format }));
                }
            }
            if !cells.is_empty() {
                changed = true;
                self.write(index, cells.iter().map(|(at, cell)| (*at, cell)))?;
            }
        }
        if changed { self.recalculate() } else { Ok(()) }
    }

    /// 結果が隣のセルへ広がっている数式と、その範囲。
    pub fn spill_areas(&self, sheet: usize) -> BTreeMap<Pos, Area> {
        let mut found: BTreeMap<Pos, Area> = BTreeMap::new();
        let Some(data) = self.sheets.get(sheet) else { return found };
        let engine = self.engine.engine();
        let mut claimed = HashSet::new();
        for at in &data.formulas {
            let free = |row: u32, column: u32, claimed: &HashSet<Pos>| {
                let place = Pos::new(row, column);
                place.is_valid()
                    && engine.cell_has_spill_projection(&data.name, row, column)
                    && !data.formulas.contains(&place)
                    && !claimed.contains(&place)
            };
            let mut last = *at;
            while free(at.row, last.column + 1, &claimed) {
                last.column += 1;
            }
            while (at.column..=last.column).all(|column| free(last.row + 1, column, &claimed)) {
                last.row += 1;
            }
            if last == *at {
                continue;
            }
            for row in at.row..=last.row {
                claimed.extend((at.column..=last.column).map(|column| Pos::new(row, column)));
            }
            found.insert(*at, Area { first: *at, last });
        }
        found
    }

    fn fill(&mut self, index: usize, sheet: SheetInput) -> Result<()> {
        let SheetInput { name, mut cells, formulas, kinds } = sheet;
        let mut trees = Vec::with_capacity(formulas.len());
        for FormulaInput { at, text, value, spread, .. } in formulas {
            if !at.is_valid() {
                return Err(EditError::OutOfRange);
            }
            match self.check_loaded(index, &text) {
                Ok(tree) => {
                    trees.push((at.row, at.column, tree));
                    self.sheets[index].formulas.insert(at);
                    if has_space(&text) {
                        self.sheets[index].spaced.insert(at, text.into());
                    }
                }
                Err(reason) => {
                    cells.extend(
                        spread
                            .into_iter()
                            .map(|(at, value)| (at, Cell { content: value.into(), format: None })),
                    );
                    let kept = Arc::new(Kept { text, value, reason, since: 0, home: index });
                    cells.push((at, Content::Kept(kept).into()));
                }
            }
        }
        self.sheets[index].kinds = kinds.into_iter().collect();
        cells.sort_by_key(|(at, _)| *at);
        let mut rows = 0;
        let mut columns = 0;
        for (at, cell) in &cells {
            if !at.is_valid() {
                return Err(EditError::OutOfRange);
            }
            if cell.content != Content::Empty {
                rows = at.row;
                columns = columns.max(at.column);
            }
        }
        let data = &mut self.sheets[index];
        for (at, cell) in &mut cells {
            if let Some(format) = cell.format.take() {
                data.formats.insert(*at, format);
            }
            if let Content::Kept(kept) = &cell.content {
                data.kept.insert(*at, kept.clone());
            }
        }
        cells.retain(|(_, cell)| cell.content != Content::Empty);
        // 隙間の多い表は、区画をまるごと作らずに1つずつ入れる。
        let area = u64::from(rows) * u64::from(columns);
        if area <= 1_000_000 || area / 16 <= cells.len() as u64 {
            let mut ingest = self.engine.engine_mut().begin_bulk_ingest_arrow();
            ingest.add_sheet(&name, columns as usize, CHUNK_ROWS);
            let mut row = vec![LiteralValue::Empty; columns as usize];
            let mut cells = cells.into_iter().peekable();
            for number in 1..=rows {
                row.fill(LiteralValue::Empty);
                while let Some((at, cell)) = cells.next_if(|(at, _)| at.row == number) {
                    row[at.column as usize - 1] = literal(cell.content);
                }
                ingest.append_row(&name, &row)?;
            }
            ingest.finish()?;
        } else {
            let batch: BTreeMap<_, _> = cells
                .into_iter()
                .map(|(at, cell)| {
                    let value = Some(literal(cell.content));
                    ((at.row, at.column), CellData { value, formula: None, style: None })
                })
                .collect();
            if let Some(start) = batch.keys().next().copied() {
                self.engine.write_range(&name, start, batch)?;
            }
        }
        if !trees.is_empty() {
            self.engine.engine_mut().bulk_set_formulas(&name, trees)?;
        }
        Ok(())
    }

    /// 読み込んだ数式が計算できるかを調べる。できなければ、その理由を返す。
    fn check_loaded(&self, sheet: usize, text: &str) -> std::result::Result<ASTNode, String> {
        let tree = check_formula(text).map_err(|error| error.to_string())?;
        self.check_references(&tree).map_err(|error| error.to_string())?;
        // エンジン（0.18.0）は「A1#」の参照を計算できず、#REF! にする。
        if text.contains('#') && has_spill_reference(text) {
            return Err("広がった結果への参照（#）には対応していません".to_owned());
        }
        let mut reason = None;
        // LET と LAMBDA の中では、関数と同じ形で、付けた名前を呼べる。
        let mut local = false;
        walk(&tree, &mut |node| {
            if let ASTNodeType::Function { name, .. } = &node.node_type {
                local |= name.eq_ignore_ascii_case("LET") || name.eq_ignore_ascii_case("LAMBDA");
            }
        });
        walk(&tree, &mut |node| match &node.node_type {
            ASTNodeType::Function { name, .. } if !local && !functions::exists(name) => {
                reason.get_or_insert(format!("関数「{name}」には対応していません"));
            }
            ASTNodeType::Reference { reference: ReferenceType::NamedRange(name), .. } => {
                let found = self
                    .names
                    .iter()
                    .filter(|known| same_name(&known.name, name))
                    .filter(|known| known.scope.is_none_or(|scope| scope == sheet))
                    .max_by_key(|known| known.scope.is_some());
                if found.is_some_and(|name| matches!(name.target, Target::Unsupported)) {
                    reason.get_or_insert(format!("名前「{name}」の内容には対応していません"));
                }
            }
            ASTNodeType::Reference { reference: ReferenceType::Table(_), .. } => {
                reason.get_or_insert("テーブルへの参照を読めませんでした".to_owned());
            }
            _ => {}
        });
        reason.map_or(Ok(tree), Err)
    }

    /// 名前の指す場所を、今の行・列・シートに合わせる。
    pub(crate) fn sync_names(&mut self) -> Result<()> {
        let names = self.names.clone();
        names.iter().try_for_each(|name| self.define(name))
    }

    /// エンジンから名前を消す。
    pub(crate) fn undefine(&mut self, name: &Name) {
        let layout = self.layout_since(name.since);
        let engine = self.engine.engine_mut();
        let scope = match name.scope {
            None => Some(NameScope::Workbook),
            Some(first) => {
                layout.name(first).and_then(|sheet| engine.sheet_id(sheet)).map(NameScope::Sheet)
            }
        };
        // 計算に使っていない名前は、エンジンにない。
        if let Some(scope) = scope {
            let _ = engine.delete_name(&name.name, scope);
        }
    }

    pub(crate) fn define(&mut self, name: &Name) -> Result<()> {
        let layout = self.layout_since(name.since);
        let engine = self.engine.engine_mut();
        let sheet_id = |first: usize| layout.name(first).and_then(|sheet| engine.sheet_id(sheet));
        let scope = match name.scope {
            None => NameScope::Workbook,
            // 使えるシートごと消えている。
            Some(first) => match sheet_id(first) {
                Some(id) => NameScope::Sheet(id),
                None => return Ok(()),
            },
        };
        let definition = match &name.target {
            Target::Unsupported => return Ok(()),
            Target::Value(value) => NamedDefinition::Literal(value.into()),
            Target::Area(first, area) => {
                // 消えた場所を指す名前は、エンジンが #REF! にしている。
                let (Some(id), Some(area)) = (sheet_id(*first), layout.area(*first, *area)) else {
                    return Ok(());
                };
                let cell =
                    |at: Pos| CellRef::new(id, Coord::from_excel(at.row, at.column, true, true));
                if area.first == area.last {
                    NamedDefinition::Cell(cell(area.first))
                } else {
                    NamedDefinition::Range(RangeRef::new(cell(area.first), cell(area.last)))
                }
            }
        };
        if engine.update_name(&name.name, definition.clone(), scope).is_err() {
            engine.define_name(&name.name, definition, scope)?;
        }
        Ok(())
    }
}

fn literal(content: Content) -> LiteralValue {
    match content {
        Content::Text(text) => LiteralValue::Text(text),
        other => other.literal(),
    }
}

/// 範囲をそのまま受け取る関数。ほかの関数に範囲を渡すと、値ごとに計算が繰り返される。
const TAKES_RANGES: &str = " SUM AVERAGE AVERAGEA COUNT COUNTA COUNTBLANK MIN MAX MINA MAXA \
MEDIAN PRODUCT STDEV STDEVP STDEVA STDEVPA STDEV.S STDEV.P VAR VARP VARA VARPA VAR.S VAR.P LARGE \
SMALL RANK RANK.EQ RANK.AVG SUMIF SUMIFS COUNTIF COUNTIFS AVERAGEIF AVERAGEIFS MAXIFS MINIFS \
VLOOKUP HLOOKUP LOOKUP XLOOKUP XMATCH MATCH INDEX OFFSET ROW COLUMN ROWS COLUMNS AREAS SUMPRODUCT \
SUBTOTAL AGGREGATE AND OR XOR CONCAT TEXTJOIN NPV XNPV IRR XIRR MIRR MODE MODE.SNGL QUARTILE \
QUARTILE.INC QUARTILE.EXC PERCENTILE PERCENTILE.INC PERCENTILE.EXC PERCENTRANK PERCENTRANK.INC \
PERCENTRANK.EXC CORREL COVAR COVARIANCE.S COVARIANCE.P PEARSON RSQ SLOPE INTERCEPT FORECAST \
FORECAST.LINEAR STEYX AVEDEV DEVSQ GEOMEAN HARMEAN TRIMMEAN KURT SKEW SUMSQ SUMX2MY2 SUMX2PY2 \
SUMXMY2 GCD LCM NETWORKDAYS WORKDAY NETWORKDAYS.INTL WORKDAY.INTL FREQUENCY MDETERM ISREF \
FORMULATEXT SHEET CELL PHONETIC ";

/// 配列として計算しないと、結果が変わりうる数式か。
/// xlsx では、そのことを書いておかないと、Excel が範囲の1つのセルだけを使って計算する。
pub fn needs_array(text: &str) -> bool {
    let Ok(tree) = formualizer::parse::parser::parse(text) else { return false };
    let is_range = |node: &ASTNode| match &node.node_type {
        ASTNodeType::Reference { reference, .. } => {
            !matches!(reference, ReferenceType::Cell { .. })
        }
        ASTNodeType::Array(_) => true,
        ASTNodeType::UnaryOp { op, .. } => op.as_str() == "#",
        ASTNodeType::Function { name, .. } => {
            ARRAYS.contains(&format!(" {} ", name.to_uppercase()))
        }
        _ => false,
    };
    let mut found = is_range(&tree);
    walk(&tree, &mut |node| match &node.node_type {
        ASTNodeType::Function { name, args } => {
            let name = name.to_uppercase();
            found |= ARRAYS.contains(&format!(" {name} "));
            found |= !TAKES_RANGES.contains(&format!(" {name} ")) && args.iter().any(is_range);
        }
        ASTNodeType::BinaryOp { op, left, right } if !matches!(op.as_str(), ":" | "," | " ") => {
            found |= is_range(left) || is_range(right);
        }
        ASTNodeType::UnaryOp { op, expr } if op.as_str() != "@" => found |= is_range(expr),
        ASTNodeType::Call { .. } => found = true,
        _ => {}
    });
    found
}

/// 配列を返す関数。
const ARRAYS: &str = " FILTER SORT SORTBY UNIQUE SEQUENCE RANDARRAY LET LAMBDA MAP REDUCE SCAN \
MAKEARRAY BYROW BYCOL TEXTSPLIT VSTACK HSTACK TOCOL TOROW WRAPROWS WRAPCOLS TAKE DROP CHOOSEROWS \
CHOOSECOLS EXPAND TRANSPOSE MMULT MINVERSE MUNIT LINEST LOGEST TREND GROWTH MODE.MULT GROUPBY \
PIVOTBY TRIMRANGE REGEXEXTRACT ";

/// 「A1#」の形があるか。
fn has_spill_reference(text: &str) -> bool {
    let marked = crate::refs::rewrite(text, |found| found.shape.map(|_| "\u{1}".to_owned()));
    marked.contains("\u{1}#")
}
