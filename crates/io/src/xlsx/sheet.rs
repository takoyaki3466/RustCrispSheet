//! シート単位の設定の読み書き。枠の固定・寸法・結合・フィルター・条件付き書式・入力規則。
//!
//! 保存のときは、元のファイルの書き方を読み直して今の内容と比べ、同じなら触らない。
//! アプリが知らない決まり（アイコンなど）は、読むときに飛ばし、書くときにそのまま残す。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use rust_crisp_sheet_core::condition::{
    self, Average, ColorScale, ColorStop, Compare, Condition, DataBar, Rank, RuleKind, TextMatch,
    Threshold,
};
use rust_crisp_sheet_core::filter::{self, Filter, Join, NumberOp, TextOp};
use rust_crisp_sheet_core::format::plain;
use rust_crisp_sheet_core::refs::{quote_sheet, rewrite};
use rust_crisp_sheet_core::style::CellStyle;
use rust_crisp_sheet_core::validation::{
    self, Entry, Kind, ListSource, Message, Severity, subtract_area,
};
use rust_crisp_sheet_core::{Area, Axis, Book, ColumnKind, Frozen, Pos, Sizes, Value, format};

use super::cells::unescape_control;
use super::color::hex;
use super::formula::{TableRef, from_file, to_file};
use super::print;
use super::styles::{Styles, from_condition, to_condition};
use super::xml::{Element, Node};
use crate::error::{Error, Result};

const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const XM: &str = "http://schemas.microsoft.com/office/excel/2006/main";
/// 拡張の置き場所の名前。
const EXT_RULE: &str = "{B025F937-C7B1-47D3-B67F-A62EFF666E3E}";
const EXT_CONDITIONS: &str = "{78C0D931-6437-407d-A8EE-F0AAD7539E65}";

/// シートの部品の中での、要素の並びの決まり。
const ORDER: [&str; 38] = [
    "sheetPr",
    "dimension",
    "sheetViews",
    "sheetFormatPr",
    "cols",
    "sheetData",
    "sheetCalcPr",
    "sheetProtection",
    "protectedRanges",
    "scenarios",
    "autoFilter",
    "sortState",
    "dataConsolidate",
    "customSheetViews",
    "mergeCells",
    "phoneticPr",
    "conditionalFormatting",
    "dataValidations",
    "hyperlinks",
    "printOptions",
    "pageMargins",
    "pageSetup",
    "headerFooter",
    "rowBreaks",
    "colBreaks",
    "customProperties",
    "cellWatches",
    "ignoredErrors",
    "smartTags",
    "drawing",
    "legacyDrawing",
    "legacyDrawingHF",
    "picture",
    "oleObjects",
    "controls",
    "webPublishItems",
    "tableParts",
    "extLst",
];

/// 決まった順の場所に足す。
pub fn place(elements: &mut Vec<Element>, new: Element) {
    let rank = |element: &Element| ORDER.iter().position(|name| *name == element.local());
    let wanted = rank(&new);
    let before = |old: &Element| {
        // 互換のための囲みは、中にある要素の場所に置いてある。
        let rank = rank(old).or_else(|| old.elements().flat_map(Element::elements).find_map(rank));
        rank.is_some() && rank <= wanted
    };
    let at = elements.iter().rposition(before).map_or(0, |at| at + 1);
    elements.insert(at, new);
}

pub fn find<'a>(elements: &'a [Element], name: &str) -> Option<&'a Element> {
    elements.iter().find(|element| element.local() == name)
}

pub fn number<T: std::str::FromStr>(element: &Element, name: &str) -> Option<T> {
    element.attr(name).and_then(|text| text.trim().parse().ok())
}

pub fn is_on(element: &Element, name: &str) -> bool {
    element.attr(name).is_some_and(|on| matches!(on.as_str(), "1" | "true"))
}

fn areas_of(text: &str) -> Vec<Area> {
    text.split_whitespace().filter_map(Area::parse).collect()
}

fn join_areas(areas: &[Area]) -> String {
    areas.iter().map(Area::to_string).collect::<Vec<_>>().join(" ")
}

pub fn child(parent: &mut Element, element: Element) {
    parent.children.push(Node::Element(element));
}

fn with_text(name: &str, text: &str) -> Element {
    let mut element = Element::new(name);
    element.set_text(text);
    element
}

// ---- 参照 ----

/// 1つの範囲だけの参照。
pub struct Reference {
    /// シートの番号。書いてなければ `None`。
    pub sheet: Option<usize>,
    pub area: Area,
    /// 行と列に、すべて「$」が付いているか。
    pub fixed: bool,
}

pub fn read_reference(text: &str, names: &[String]) -> Option<Reference> {
    let text = text.trim().trim_start_matches('=');
    let mut found = None;
    let mut wrong = false;
    let rest = rewrite(text, |reference| {
        let sheet = match &reference.sheet {
            None => None,
            Some(name) => {
                let name = name.to_lowercase();
                let index = names.iter().position(|sheet| sheet.to_lowercase() == name);
                wrong |= index.is_none();
                index
            }
        };
        wrong |= reference.external || reference.last_sheet.is_some() || found.is_some();
        match reference.shape {
            Some(shape) => {
                let mut fixed = true;
                shape.map(
                    |line| {
                        fixed &= line.fixed;
                        Some(line)
                    },
                    Some,
                );
                shape.map(Some, |line| {
                    fixed &= line.fixed;
                    Some(line)
                });
                found = Some(Reference { sheet, area: Area::from(shape), fixed });
            }
            None => wrong = true,
        }
        Some(String::new())
    });
    found.filter(|_| !wrong && rest.trim().is_empty())
}

/// 「$」の付いた参照。
pub fn write_reference(sheet: Option<&str>, area: Area) -> String {
    let cell =
        |at: Pos| format!("${}${}", rust_crisp_sheet_core::address::column_name(at.column), at.row);
    let prefix = sheet.map_or(String::new(), |name| format!("{}!", quote_sheet(name)));
    if area.first == area.last {
        format!("{prefix}{}", cell(area.first))
    } else {
        format!("{prefix}{}:{}", cell(area.first), cell(area.last))
    }
}

// ---- 枠の固定 ----

pub fn read_frozen(views: Option<&Element>) -> Frozen {
    let Some(view) = views.and_then(|views| views.elements().next()) else {
        return Frozen::default();
    };
    let Some(pane) = view.child("pane") else { return Frozen::default() };
    if !pane.attr("state").is_some_and(|state| state.starts_with("frozen")) {
        return Frozen::default();
    }
    let start = view.attr("topLeftCell").and_then(|at| Pos::parse(&at)).unwrap_or(Pos::new(1, 1));
    let split = |name| number::<f64>(pane, name).filter(|n| *n > 0.).map(|n| n as u32);
    Frozen::new(
        split("ySplit").map_or(0, |rows| (rows + start.row - 1).min(Axis::Rows.limit() - 1)),
        split("xSplit")
            .map_or(0, |columns| (columns + start.column - 1).min(Axis::Columns.limit() - 1)),
    )
}

fn write_frozen(view: &mut Element, frozen: Frozen) {
    view.retain(|child| !matches!(child.local(), "pane" | "selection"));
    view.set_attr("topLeftCell", None);
    if frozen.is_empty() {
        return;
    }
    let mut pane = Element::new(&view.sibling_name("pane"));
    if frozen.columns > 0 {
        pane.set_attr("xSplit", Some(&frozen.columns.to_string()));
    }
    if frozen.rows > 0 {
        pane.set_attr("ySplit", Some(&frozen.rows.to_string()));
    }
    let corner = Pos::new(frozen.rows + 1, frozen.columns + 1).to_string();
    let names: &[&str] = match (frozen.rows > 0, frozen.columns > 0) {
        (true, true) => &["topRight", "bottomLeft", "bottomRight"],
        (true, false) => &["bottomLeft"],
        _ => &["topRight"],
    };
    pane.set_attr("topLeftCell", Some(&corner));
    pane.set_attr("activePane", names.last().copied());
    pane.set_attr("state", Some("frozen"));
    let selection = view.sibling_name("selection");
    let mut nodes = vec![Node::Element(pane)];
    nodes.extend(names.iter().map(|name| {
        let element = Element::new(&selection).with("pane", name);
        Node::Element(element.with("activeCell", &corner).with("sqref", &corner))
    }));
    view.children.splice(0..0, nodes);
}

// ---- 寸法と、行・列の書式 ----

/// ファイルの列の幅（数字の幅の何倍か）を px にする。
fn to_px(width: f64, digit: f32) -> f32 {
    let digit = f64::from(digit);
    ((256. * width + (128. / digit).trunc()) / 256. * digit).trunc() as f32
}

fn from_px(px: f32, digit: f32) -> f64 {
    (f64::from(px) / f64::from(digit) * 256.).round() / 256.
}

/// 行の高さは pt で書いてある。
pub fn height_px(points: f32) -> f32 {
    (points * 4. / 3.).round()
}

pub fn height_points(px: f32) -> f32 {
    px * 0.75
}

/// 標準の幅と高さ。書いてなければ、Excel と同じ決まりで求める。
pub fn read_defaults(format: Option<&Element>, digit: f32) -> Sizes {
    let width = format.and_then(|format| number::<f64>(format, "defaultColWidth"));
    let width = width.map_or_else(
        || {
            let count = format.and_then(|f| number::<f32>(f, "baseColWidth")).unwrap_or(8.);
            // 数字8文字と余白を、8 px の倍数に切り上げる。
            ((count * digit + 5.) / 8.).ceil() * 8.
        },
        |width| to_px(width, digit),
    );
    let height = format.and_then(|format| number::<f32>(format, "defaultRowHeight"));
    let height = height.map_or(if digit >= 8. { 25. } else { 20. }, height_px);
    Sizes::with_defaults(width, height)
}

/// 列の設定。
#[derive(Default)]
pub struct Columns {
    pub styles: BTreeMap<u32, Arc<CellStyle>>,
    pub text: BTreeSet<u32>,
}

/// `<cols>` を読む。幅と、隠した列は `sizes` に入れる。
pub fn read_columns(
    cols: Option<&Element>,
    digit: f32,
    styles: &Styles,
    sizes: &mut Sizes,
) -> Columns {
    let mut found = Columns::default();
    let usual = styles.look(0);
    // 同じ列を何度も挙げるファイルで、際限なく増えないようにする。
    let mut seen = vec![false; Axis::Columns.limit() as usize + 1];
    for col in cols.into_iter().flat_map(Element::elements) {
        let (Some(first), Some(last)) = (number::<u32>(col, "min"), number::<u32>(col, "max"))
        else {
            continue;
        };
        let width = number::<f64>(col, "width").map(|width| to_px(width, digit));
        let hidden = is_on(col, "hidden") || width == Some(0.);
        let style = number::<u32>(col, "style");
        let look = style.map(|style| styles.look(style)).filter(|look| *look != usual);
        let text = style.and_then(|style| styles.format(style)).map(AsRef::as_ref) == Some("@");
        for column in first.max(1)..=last.min(Axis::Columns.limit()) {
            if std::mem::replace(&mut seen[column as usize], true) {
                continue;
            }
            if let Some(width) = width.filter(|width| *width > 0.) {
                sizes.load_width(column, width);
            }
            if hidden {
                sizes.set_hidden(Axis::Columns, column, column, true);
            }
            if let Some(look) = &look {
                found.styles.insert(column, look.clone());
            }
            if text {
                found.text.insert(column);
            }
        }
    }
    found
}

/// 列の書式。左端の列から、右端の列と書式の番号を引く。
pub type ColumnStyles = BTreeMap<u32, (u32, u32)>;

pub fn column_styles(cols: Option<&Element>) -> ColumnStyles {
    let mut found = BTreeMap::new();
    for column in cols.into_iter().flat_map(Element::elements) {
        if let (Some(first), Some(last), Some(style)) =
            (number(column, "min"), number(column, "max"), number(column, "style"))
        {
            found.insert(first, (last, style));
        }
    }
    found
}

/// 書くときに見るもの。
pub struct Writer<'a> {
    pub book: &'a Book,
    pub sheet: usize,
    pub names: &'a [String],
    pub styles: &'a RefCell<Styles>,
    /// シートの番号を、今のブックに合わせたテーブル。
    pub tables: &'a [TableRef],
    /// ファイルの長さの決まりを守るか。
    pub strict: bool,
    /// 要素の名前に付ける接頭辞（`x:` など）。
    pub prefix: String,
}

impl Writer<'_> {
    fn make(&self, name: &str) -> Element {
        Element::new(&format!("{}{name}", self.prefix))
    }

    /// `<sheetData>` より前の要素を、今の内容に合わせる。
    pub fn change_head(&self, head: &mut Vec<Element>) {
        let sizes = self.book.sizes(self.sheet);
        let digit = self.styles.borrow().digit_width();

        let frozen = self.book.frozen(self.sheet);
        if read_frozen(find(head, "sheetViews")) != frozen {
            if find(head, "sheetViews").is_none_or(|views| !views.has_elements()) {
                head.retain(|element| element.local() != "sheetViews");
                let mut views = self.make("sheetViews");
                child(&mut views, self.make("sheetView").with("workbookViewId", "0"));
                place(head, views);
            }
            let views = head.iter_mut().find(|element| element.local() == "sheetViews");
            if let Some(view) = views.and_then(|views| views.elements_mut().next()) {
                write_frozen(view, frozen);
            }
        }

        let defaults = read_defaults(find(head, "sheetFormatPr"), digit);
        let (width, height) = (sizes.default_width(), sizes.default_height());
        if defaults.default_width() != width || defaults.default_height() != height {
            if find(head, "sheetFormatPr").is_none() {
                place(head, self.make("sheetFormatPr"));
            }
            let format = head.iter_mut().find(|element| element.local() == "sheetFormatPr");
            if let Some(format) = format {
                format.set_attr("defaultColWidth", Some(&from_px(width, digit).to_string()));
                format.set_attr("defaultRowHeight", Some(&height_points(height).to_string()));
                format.set_attr("customHeight", Some("1"));
            }
        }
        self.change_columns(head, digit);
        print::write_head(head, &self.prefix, self.book.print(self.sheet));
    }

    fn change_columns(&self, head: &mut Vec<Element>, digit: f32) {
        let sizes = self.book.sizes(self.sheet);
        let sheet_styles = self.book.style(self.sheet);
        let mut before = Sizes::with_defaults(sizes.default_width(), sizes.default_height());
        let old = read_columns(find(head, "cols"), digit, &self.styles.borrow(), &mut before);
        let texts: BTreeSet<u32> = self
            .book
            .column_kinds(self.sheet)
            .filter(|(_, kind)| *kind == ColumnKind::Text)
            .map(|(column, _)| column)
            .collect();
        let same = (1..=Axis::Columns.limit()).all(|column| {
            before.kept_width(column) == sizes.kept_width(column)
                && old.styles.get(&column) == sheet_styles.column_style(column)
        });
        if same && before.hidden_columns() == sizes.hidden_columns() && old.text == texts {
            return;
        }
        let raws: Vec<Element> =
            find(head, "cols").into_iter().flat_map(Element::elements).cloned().collect();
        let mut raw_of: Vec<Option<usize>> = vec![None; Axis::Columns.limit() as usize + 1];
        for (index, raw) in raws.iter().enumerate() {
            let (first, last) = (number(raw, "min").unwrap_or(1), number(raw, "max").unwrap_or(0));
            for column in first.max(1)..=last.min(Axis::Columns.limit()) {
                raw_of[column as usize].get_or_insert(index);
            }
        }
        let mut cols = self.make("cols");
        let usual = sheet_styles.default_style();
        let describe = |column: u32| {
            let look = sheet_styles.column_style(column).unwrap_or(&usual).clone();
            let hidden = sizes.hidden_columns().contains(&column);
            let width = sizes.kept_width(column);
            (raw_of[column as usize], width, hidden, look, texts.contains(&column))
        };
        let mut first = 1;
        while first <= Axis::Columns.limit() {
            let (raw, width, hidden, look, text) = describe(first);
            let here = (raw, width, hidden, look.clone(), text);
            let mut last = first;
            while last < Axis::Columns.limit() && describe(last + 1) == here {
                last += 1;
            }
            let plain = raw.is_none()
                && width == sizes.default_width()
                && !hidden
                && !text
                && look == usual;
            if !plain {
                let mut element = match raw {
                    Some(raw) => raws[raw].clone(),
                    None => self.make("col"),
                };
                element.set_attr("min", Some(&first.to_string()));
                element.set_attr("max", Some(&last.to_string()));
                let old = number::<f64>(&element, "width").map(|width| to_px(width, digit));
                if old != Some(width) && !(hidden && old == Some(0.)) {
                    element.set_attr("width", Some(&from_px(width, digit).to_string()));
                    element.set_attr("customWidth", Some("1"));
                }
                if hidden != is_on(&element, "hidden") {
                    element.set_attr("hidden", hidden.then_some("1"));
                }
                let base = number::<u32>(&element, "style").unwrap_or(0);
                let mut styles = self.styles.borrow_mut();
                let was_text = styles.format(base).map(AsRef::as_ref) == Some("@");
                let format = match (text, was_text) {
                    (true, _) => Some(Arc::from("@")),
                    (false, true) => None,
                    (false, false) => styles.format(base).cloned(),
                };
                let style = styles.with(base, &look, format.as_ref());
                if style != base {
                    element.set_attr("style", Some(&style.to_string()));
                }
                child(&mut cols, element);
            }
            first = last + 1;
        }
        head.retain(|element| element.local() != "cols");
        if cols.has_elements() {
            place(head, cols);
        }
    }

    /// `<sheetData>` より後の要素を、今の内容に合わせる。
    pub fn change_tail(&self, tail: &mut Vec<Element>) -> Result<()> {
        self.change_merges(tail);
        self.change_filter(tail);
        self.change_conditions(tail);
        print::write_tail(tail, &self.prefix, self.book.print(self.sheet));
        self.change_validations(tail)
    }

    /// テーブルと重なるところには、結合もフィルターも書けない（Excel が開けなくなる）。
    fn on_table(&self, area: Area) -> bool {
        on_table(self.tables, self.sheet, area)
    }

    fn change_merges(&self, tail: &mut Vec<Element>) {
        let mut wanted = self.book.merges(self.sheet).all().to_vec();
        wanted.retain(|area| !self.on_table(*area));
        wanted.sort_by_key(|area| area.first);
        let mut old = read_merges(find(tail, "mergeCells"));
        old.sort_by_key(|area| area.first);
        if old == wanted {
            return;
        }
        tail.retain(|element| element.local() != "mergeCells");
        if wanted.is_empty() {
            return;
        }
        let mut list = self.make("mergeCells").with("count", &wanted.len().to_string());
        for area in wanted {
            child(&mut list, self.make("mergeCell").with("ref", &area.to_string()));
        }
        place(tail, list);
    }

    fn change_filter(&self, tail: &mut Vec<Element>) {
        let wanted = self.book.filter(self.sheet).filter(|filter| !self.on_table(filter.area()));
        let old = find(tail, "autoFilter").and_then(read_filter).map(|mut old| {
            old.expand_dates(self.book, self.sheet);
            old.filter
        });
        if old.as_ref() == wanted {
            return;
        }
        tail.retain(|element| {
            element.local() != "autoFilter" && (element.local() != "sortState" || wanted.is_some())
        });
        if let Some(filter) = wanted {
            place(tail, self.write_filter(filter));
        }
    }

    pub fn write_filter(&self, filter: &Filter) -> Element {
        let area = filter.area();
        let mut out = self.make("autoFilter").with("ref", &area.to_string());
        for column in area.first.column..=area.last.column {
            let Some(condition) = filter.condition(column) else { continue };
            let index = (column - area.first.column).to_string();
            let mut element = self.make("filterColumn").with("colId", &index);
            let custom = |first: Element, second: Option<(Join, Element)>| {
                let mut list = self.make("customFilters");
                if matches!(second, Some((Join::And, _))) {
                    list.set_attr("and", Some("1"));
                }
                child(&mut list, first);
                if let Some((_, second)) = second {
                    child(&mut list, second);
                }
                list
            };
            let inner = match condition {
                filter::Condition::Values(values) => {
                    let mut list = self.make("filters");
                    if values.contains("") {
                        list.set_attr("blank", Some("1"));
                    }
                    for value in values.iter().filter(|value| !value.is_empty()) {
                        child(&mut list, self.make("filter").with("val", value));
                    }
                    list
                }
                filter::Condition::Blank => self.make("filters").with("blank", "1"),
                filter::Condition::NotBlank => {
                    let rule = self.make("customFilter").with("operator", "notEqual");
                    custom(rule.with("val", " "), None)
                }
                filter::Condition::Custom { first, second } => custom(
                    self.write_filter_rule(first),
                    second.as_ref().map(|(join, rule)| (*join, self.write_filter_rule(rule))),
                ),
                filter::Condition::TopBottom { top, count, percent } => {
                    let mut element = self.make("top10").with("val", &count.to_string());
                    if !top {
                        element.set_attr("top", Some("0"));
                    }
                    if *percent {
                        element.set_attr("percent", Some("1"));
                    }
                    element
                }
            };
            child(&mut element, inner);
            child(&mut out, element);
        }
        out
    }

    fn write_filter_rule(&self, rule: &filter::Rule) -> Element {
        let (operator, value) = match rule {
            filter::Rule::Number(op, value) => {
                let operator = match op {
                    NumberOp::Equal => None,
                    NumberOp::NotEqual => Some("notEqual"),
                    NumberOp::Greater => Some("greaterThan"),
                    NumberOp::GreaterOrEqual => Some("greaterThanOrEqual"),
                    NumberOp::Less => Some("lessThan"),
                    NumberOp::LessOrEqual => Some("lessThanOrEqual"),
                };
                (operator, plain(*value))
            }
            filter::Rule::Text(op, text) => {
                let exact = || {
                    let text = text.replace('~', "~~");
                    text.replace('*', "~*").replace('?', "~?")
                };
                match op {
                    TextOp::Equal => (None, text.clone()),
                    TextOp::NotEqual => (Some("notEqual"), text.clone()),
                    TextOp::Contains => (None, format!("*{}*", exact())),
                    TextOp::NotContains => (Some("notEqual"), format!("*{}*", exact())),
                    TextOp::StartsWith => (None, format!("{}*", exact())),
                    TextOp::EndsWith => (None, format!("*{}", exact())),
                }
            }
        };
        let mut element = self.make("customFilter");
        element.set_attr("operator", operator);
        element.with("val", &value)
    }

    fn change_conditions(&self, tail: &mut Vec<Element>) {
        let mut left: Vec<&condition::Rule> = self.book.conditions(self.sheet).iter().collect();
        let mut gone: HashSet<String> = HashSet::new();
        let extension = find(tail, "extLst").cloned();
        for list in tail.iter_mut().filter(|e| e.local() == "conditionalFormatting") {
            let areas = list.attr("sqref").map(|text| areas_of(&text)).unwrap_or_default();
            list.retain(|rule| {
                if rule.local() != "cfRule" {
                    return true;
                }
                let known =
                    self.source(&self.styles.borrow()).rule(rule, &areas, extension.as_ref());
                let Some(known) = known else { return true };
                if let Some(index) = left.iter().position(|rule| **rule == known) {
                    left.remove(index);
                    return true;
                }
                gone.extend(extension_id(rule));
                false
            });
        }
        tail.retain(|list| {
            list.local() != "conditionalFormatting" || list.child("cfRule").is_some()
        });
        if !gone.is_empty() {
            edit_extensions(tail, |element| {
                if element.local() == "conditionalFormatting" {
                    element.retain(|rule| {
                        rule.local() != "cfRule"
                            || rule.attr("id").is_none_or(|id| !gone.contains(&id))
                    });
                    return element.child("cfRule").is_some();
                }
                true
            });
        }
        let taken = extension.map(|element| {
            let mut text = String::new();
            element.write(&mut text);
            text
        });
        let mut serial = 0u32;
        let mut bars = Vec::new();
        for rule in left {
            let mut list =
                self.make("conditionalFormatting").with("sqref", &join_areas(&rule.areas));
            let Some(mut element) = self.write_rule(rule) else { continue };
            if let RuleKind::DataBar(bar) = &rule.kind {
                let id = loop {
                    serial += 1;
                    let id = format!("{{7AB1EED1-0000-4000-8000-{:04X}{serial:08X}}}", self.sheet);
                    if taken.as_ref().is_none_or(|text| !text.contains(&id)) {
                        break id;
                    }
                };
                let mut extension = self.make("ext").with("xmlns:x14", X14).with("uri", EXT_RULE);
                child(&mut extension, with_text("x14:id", &id));
                let mut extensions = self.make("extLst");
                child(&mut extensions, extension);
                child(&mut element, extensions);
                bars.push(write_bar(bar, &id, &rule.areas));
            }
            child(&mut list, element);
            place(tail, list);
        }
        if !bars.is_empty() {
            self.add_bars(tail, bars);
        }
    }

    /// データバーの細かな見え方は、拡張の置き場所に書く。
    fn add_bars(&self, tail: &mut Vec<Element>, bars: Vec<Element>) {
        if find(tail, "extLst").is_none() {
            place(tail, self.make("extLst"));
        }
        let Some(list) = tail.iter_mut().find(|element| element.local() == "extLst") else {
            return;
        };
        let has = |ext: &Element| {
            ext.attr("uri").is_some_and(|uri| uri.eq_ignore_ascii_case(EXT_CONDITIONS))
        };
        if !list.elements().any(has) {
            let mut ext = self.make("ext").with("xmlns:x14", X14).with("uri", EXT_CONDITIONS);
            child(&mut ext, Element::new("x14:conditionalFormattings"));
            // 条件付き書式の拡張は、ほかの拡張より前に置く決まり。
            list.children.insert(0, Node::Element(ext));
        }
        let Some(ext) = list.elements_mut().find(|ext| has(ext)) else { return };
        let Some(target) = ext.child_mut("conditionalFormattings") else { return };
        target.children.extend(bars.into_iter().map(Node::Element));
    }

    fn source<'s>(&'s self, styles: &'s Styles) -> Source<'s> {
        Source { styles, tables: self.tables, sheet: self.sheet, names: self.names }
    }

    fn write_rule(&self, rule: &condition::Rule) -> Option<Element> {
        let at = rule
            .areas
            .iter()
            .map(|area| area.first)
            .reduce(|a, b| Pos::new(a.row.min(b.row), a.column.min(b.column)))?;
        let mut element = self.make("cfRule");
        let priority = rule.priority.max(1).to_string();
        let mut formulas = Vec::new();
        match &rule.kind {
            RuleKind::Format { condition, format } => {
                let look = self.styles.borrow_mut().condition_id(format);
                let quoted = |text: &str| format!("\"{}\"", text.replace('"', "\"\""));
                let kind = match condition {
                    Condition::Compare { op, first, second } => {
                        element.set_attr("operator", Some(operator_name(*op)));
                        formulas.push(plain(*first));
                        formulas.extend(second.map(plain));
                        "cellIs"
                    }
                    Condition::Text { op, query } => {
                        let text = quoted(query);
                        element.set_attr("text", Some(query));
                        let (kind, operator, formula) = match op {
                            TextMatch::Contains => (
                                "containsText",
                                "containsText",
                                format!("NOT(ISERROR(SEARCH({text},{at})))"),
                            ),
                            TextMatch::NotContains => (
                                "notContainsText",
                                "notContains",
                                format!("ISERROR(SEARCH({text},{at}))"),
                            ),
                            TextMatch::StartsWith => (
                                "beginsWith",
                                "beginsWith",
                                format!("LEFT({at},LEN({text}))={text}"),
                            ),
                            TextMatch::EndsWith => {
                                ("endsWith", "endsWith", format!("RIGHT({at},LEN({text}))={text}"))
                            }
                        };
                        element.set_attr("operator", Some(operator));
                        formulas.push(formula);
                        kind
                    }
                    Condition::Blank => {
                        formulas.push(format!("LEN(TRIM({at}))=0"));
                        "containsBlanks"
                    }
                    Condition::NotBlank => {
                        formulas.push(format!("LEN(TRIM({at}))>0"));
                        "notContainsBlanks"
                    }
                    Condition::Error => {
                        formulas.push(format!("ISERROR({at})"));
                        "containsErrors"
                    }
                    Condition::NotError => {
                        formulas.push(format!("NOT(ISERROR({at}))"));
                        "notContainsErrors"
                    }
                    Condition::Duplicate => "duplicateValues",
                    Condition::Unique => "uniqueValues",
                    Condition::Rank(rank) => {
                        if rank.percent {
                            element.set_attr("percent", Some("1"));
                        }
                        if !rank.top {
                            element.set_attr("bottom", Some("1"));
                        }
                        let count = rank.count.round().clamp(1., 1000.);
                        element.set_attr("rank", Some(&plain(count)));
                        "top10"
                    }
                    Condition::Average(average) => {
                        if matches!(average, Average::Below | Average::BelowOrEqual) {
                            element.set_attr("aboveAverage", Some("0"));
                        }
                        if matches!(average, Average::AboveOrEqual | Average::BelowOrEqual) {
                            element.set_attr("equalAverage", Some("1"));
                        }
                        "aboveAverage"
                    }
                    Condition::Formula(text) => {
                        formulas.push(to_file(text));
                        "expression"
                    }
                };
                element.set_attr("type", Some(kind));
                element.set_attr("dxfId", look.map(|id| id.to_string()).as_deref());
            }
            RuleKind::ColorScale(scale) => {
                element.set_attr("type", Some("colorScale"));
                let mut list = self.make("colorScale");
                let stops = [Some(&scale.min), scale.mid.as_ref(), Some(&scale.max)];
                for stop in stops.into_iter().flatten() {
                    child(&mut list, write_threshold(self.make("cfvo"), stop.threshold, false));
                }
                for stop in stops.into_iter().flatten() {
                    let color = hex(from_condition(stop.color));
                    child(&mut list, self.make("color").with("rgb", &color));
                }
                child(&mut element, list);
            }
            RuleKind::DataBar(bar) => {
                element.set_attr("type", Some("dataBar"));
                let mut list = self.make("dataBar");
                for (threshold, high) in [(bar.min, false), (bar.max, true)] {
                    child(&mut list, write_threshold(self.make("cfvo"), threshold, high));
                }
                let color = hex(from_condition(bar.color));
                child(&mut list, self.make("color").with("rgb", &color));
                child(&mut element, list);
            }
        }
        element.set_attr("priority", Some(&priority));
        if rule.stop_if_true {
            element.set_attr("stopIfTrue", Some("1"));
        }
        for formula in formulas {
            child(&mut element, with_text(&format!("{}formula", self.prefix), &formula));
        }
        Some(element)
    }

    fn change_validations(&self, tail: &mut Vec<Element>) -> Result<()> {
        let all = self.book.validations(self.sheet).entries();
        let mut left: Vec<&Entry> = all.iter().collect();
        let mut check = |element: &mut Element| -> bool {
            match self.source(&self.styles.borrow()).validation(element) {
                Some(known) => match left.iter().position(|entry| **entry == known) {
                    Some(index) => {
                        left.remove(index);
                        true
                    }
                    None => false,
                },
                // 知らない決まりは残す。新しい決まりと重なるところだけを外す。
                None => cut_areas(element, all),
            }
        };
        for list in tail.iter_mut().filter(|element| element.local() == "dataValidations") {
            list.retain(&mut check);
            let count = list.elements().count().to_string();
            list.set_attr("count", Some(&count));
        }
        edit_extensions(tail, |element| match element.local() {
            "dataValidation" => check(element),
            "dataValidations" => {
                let count = element.elements().count().to_string();
                element.set_attr("count", Some(&count));
                element.has_elements()
            }
            _ => true,
        });
        tail.retain(|list| list.local() != "dataValidations" || list.has_elements());
        if left.is_empty() {
            return Ok(());
        }
        if find(tail, "dataValidations").is_none() {
            place(tail, self.make("dataValidations"));
        }
        let mut new = Vec::new();
        for entry in left {
            new.push(self.write_validation(entry)?);
        }
        if let Some(list) = tail.iter_mut().find(|element| element.local() == "dataValidations") {
            list.children.extend(new.into_iter().map(Node::Element));
            let count = list.elements().count().to_string();
            list.set_attr("count", Some(&count));
        }
        Ok(())
    }

    fn write_validation(&self, entry: &Entry) -> Result<Element> {
        let rule = &entry.rule;
        let mut element = self.make("dataValidation");
        let mut formulas = Vec::new();
        let mut compare = |kind: &str, op: Compare, first: String, second: Option<String>| {
            element.set_attr("type", Some(kind));
            if op != Compare::Between {
                element.set_attr("operator", Some(operator_name(op)));
            }
            formulas.push(first);
            formulas.extend(second);
        };
        match &rule.kind {
            Kind::Integer { op, first, second } => {
                compare("whole", *op, first.to_string(), second.map(|n| n.to_string()));
            }
            Kind::Decimal { op, first, second } => {
                compare("decimal", *op, plain(*first), second.map(plain));
            }
            Kind::Date { op, first, second } => {
                compare("date", *op, plain(*first), second.map(plain));
            }
            Kind::Time { op, first, second } => {
                compare("time", *op, plain(*first), second.map(plain));
            }
            Kind::TextLength { op, first, second } => {
                compare("textLength", *op, first.to_string(), second.map(|n| n.to_string()));
            }
            Kind::List(source) => {
                element.set_attr("type", Some("list"));
                formulas.push(match source {
                    ListSource::Inline(items) => {
                        let text = items.join(",");
                        if self.strict && text.encode_utf16().count() > 255 {
                            return Err(Error::Unwritable(format!(
                                "{} の入力規則の一覧が長すぎます（全部で 255 文字まで）。\
                                 候補をセルに書き、その範囲を指定してください",
                                join_areas(&entry.areas)
                            )));
                        }
                        format!("\"{}\"", text.replace('"', "\"\""))
                    }
                    ListSource::Range { sheet, area } => write_reference(sheet.as_deref(), *area),
                    ListSource::Invalid => "#REF!".to_owned(),
                });
            }
            Kind::Formula(text) => {
                element.set_attr("type", Some("custom"));
                formulas.push(to_file(text));
            }
        }
        let style = match rule.severity {
            Severity::Stop => None,
            Severity::Warning => Some("warning"),
            Severity::Info => Some("information"),
        };
        element.set_attr("errorStyle", style);
        if rule.allow_blank {
            element.set_attr("allowBlank", Some("1"));
        }
        if rule.prompt.is_some() {
            element.set_attr("showInputMessage", Some("1"));
        }
        element.set_attr("showErrorMessage", Some("1"));
        let short = |text: &str, limit: usize| {
            let mut length = 0;
            let fits = |c: &char| {
                length += c.len_utf16();
                length <= limit
            };
            let text: String = text.chars().take_while(fits).collect();
            (!text.is_empty()).then(|| text.replace('\r', "").replace('\n', "_x000a_"))
        };
        if let Some(error) = &rule.error {
            element.set_attr("errorTitle", short(&error.title, 32).as_deref());
            element.set_attr("error", short(&error.body, 225).as_deref());
        }
        if let Some(prompt) = &rule.prompt {
            element.set_attr("promptTitle", short(&prompt.title, 32).as_deref());
            element.set_attr("prompt", short(&prompt.body, 255).as_deref());
        }
        element.set_attr("sqref", Some(&join_areas(&entry.areas)));
        for (index, formula) in formulas.iter().enumerate() {
            child(
                &mut element,
                with_text(&format!("{}formula{}", self.prefix, index + 1), formula),
            );
        }
        Ok(element)
    }
}

pub fn on_table(tables: &[TableRef], sheet: usize, area: Area) -> bool {
    tables.iter().any(|table| {
        table.sheet == sheet
            && table.area.first.row <= area.last.row
            && area.first.row <= table.area.last.row
            && table.area.first.column <= area.last.column
            && area.first.column <= table.area.last.column
    })
}

/// 拡張の中の要素を、内側から直す。`false` を返した要素は消す。
fn edit_extensions(tail: &mut Vec<Element>, mut edit: impl FnMut(&mut Element) -> bool) {
    fn walk(element: &mut Element, edit: &mut dyn FnMut(&mut Element) -> bool) -> bool {
        let had = element.has_elements();
        let leaf = matches!(element.local(), "cfRule" | "dataValidation");
        if !leaf {
            element.retain(|child| walk(child, edit));
        }
        let empty = had && !element.has_elements();
        let is_list = matches!(
            element.local(),
            "conditionalFormattings" | "dataValidations" | "ext" | "extLst"
        );
        !(empty && is_list) && edit(element)
    }
    for list in tail.iter_mut().filter(|element| element.local() == "extLst") {
        list.retain(|child| walk(child, &mut edit));
    }
    tail.retain(|element| element.local() != "extLst" || element.has_elements());
}

/// `all` と重なるところを、範囲から外す。何も残らなければ `false`。
fn cut_areas(element: &mut Element, all: &[Entry]) -> bool {
    let listed = element.attr("sqref");
    let inner = element.child("sqref").map(Element::text);
    let Some(text) = listed.clone().or(inner) else { return true };
    let mut areas = areas_of(&text);
    for cut in all.iter().flat_map(|entry| &entry.areas) {
        let mut rest = Vec::new();
        for area in areas {
            subtract_area(area, *cut, &mut rest);
        }
        areas = rest;
    }
    if areas.is_empty() {
        return false;
    }
    let new = join_areas(&areas);
    if new != text {
        if listed.is_some() {
            element.set_attr("sqref", Some(&new));
        } else if let Some(inner) = element.child_mut("sqref") {
            inner.set_text(&new);
        }
    }
    true
}

// ---- 結合とフィルター ----

pub fn read_merges(list: Option<&Element>) -> Vec<Area> {
    list.into_iter()
        .flat_map(Element::elements)
        .filter_map(|merge| Area::parse(&merge.attr("ref")?))
        .filter(|area| area.first != area.last)
        .collect()
}

/// 日付のまとまり（年だけ、年と月など）。年から秒までを、書いてあるところまで持つ。
pub type DateGroup = (u32, Vec<u32>);

pub struct ReadFilter {
    pub filter: Filter,
    pub dates: Vec<DateGroup>,
    /// アプリが知らない条件（色など）の数。
    pub unknown: usize,
}

impl ReadFilter {
    /// 日付のまとまりを、今のセルに見えている文字に直す。
    pub fn expand_dates(&mut self, book: &Book, sheet: usize) {
        if self.dates.is_empty() {
            return;
        }
        let area = self.filter.area();
        let mut found: BTreeMap<u32, BTreeSet<String>> = BTreeMap::new();
        book.visit_rows(sheet, |row, used| {
            if row > area.last.row {
                return false;
            }
            for cell in used.iter().filter(|_| row > area.first.row) {
                let groups = self.dates.iter().filter(|(column, _)| *column == cell.column);
                let mut groups = groups.peekable();
                if groups.peek().is_none() {
                    continue;
                }
                let value = book.value(sheet, Pos::new(row, cell.column));
                if !matches!(value, Value::Number(_)) {
                    continue;
                }
                let parts = format::display(&value, Some("yyyy-m-d-h-m-s"));
                let parts: Vec<u32> = parts.split('-').filter_map(|p| p.parse().ok()).collect();
                if groups.any(|(_, group)| parts.starts_with(group)) {
                    let text = format::display(&value, cell.cell.format.as_deref());
                    found.entry(cell.column).or_default().insert(text);
                }
            }
            true
        });
        for (column, texts) in found {
            let mut values = match self.filter.condition(column) {
                Some(filter::Condition::Values(values)) => values.clone(),
                _ => BTreeSet::new(),
            };
            values.extend(texts);
            self.filter.set_condition(column, filter::Condition::Values(values));
        }
        self.dates.clear();
    }
}

pub fn read_filter(element: &Element) -> Option<ReadFilter> {
    let area = Area::parse(&element.attr("ref")?)?;
    let mut found = ReadFilter { filter: Filter::new(area)?, dates: Vec::new(), unknown: 0 };
    for column in element.elements().filter(|child| child.local() == "filterColumn") {
        let Some(index) = number::<u32>(column, "colId") else { continue };
        let Some(inner) = column.elements().next() else { continue };
        let column = area.first.column.saturating_add(index);
        match read_filter_condition(inner, column, &mut found.dates) {
            Some(condition) => {
                found.filter.set_condition(column, condition);
            }
            None => found.unknown += 1,
        }
    }
    Some(found)
}

fn read_filter_condition(
    inner: &Element,
    column: u32,
    dates: &mut Vec<DateGroup>,
) -> Option<filter::Condition> {
    Some(match inner.local() {
        "filters" => {
            let mut values = BTreeSet::new();
            for item in inner.elements() {
                match item.local() {
                    "filter" => {
                        values.insert(item.attr("val").unwrap_or_default());
                    }
                    "dateGroupItem" => {
                        let names = ["year", "month", "day", "hour", "minute", "second"];
                        let parts = names.iter().map_while(|name| number(item, name)).collect();
                        dates.push((column, parts));
                    }
                    _ => {}
                }
            }
            if is_on(inner, "blank") {
                if values.is_empty() && !inner.has_elements() {
                    return Some(filter::Condition::Blank);
                }
                values.insert(String::new());
            }
            filter::Condition::Values(values)
        }
        "customFilters" => {
            let rules: Vec<&Element> = inner.elements().collect();
            let value = |rule: &Element| rule.attr("val").unwrap_or_default();
            if let [rule] = rules[..]
                && rule.attr("operator").as_deref() == Some("notEqual")
                && value(rule).trim().is_empty()
            {
                return Some(filter::Condition::NotBlank);
            }
            let join = if is_on(inner, "and") { Join::And } else { Join::Or };
            let first = read_filter_rule(rules.first()?)?;
            let second = match rules.get(1) {
                Some(rule) => Some((join, read_filter_rule(rule)?)),
                None => None,
            };
            filter::Condition::Custom { first, second }
        }
        "top10" => filter::Condition::TopBottom {
            top: inner.attr("top").is_none_or(|top| matches!(top.as_str(), "1" | "true")),
            count: number::<f64>(inner, "val")? as usize,
            percent: is_on(inner, "percent"),
        },
        _ => return None,
    })
}

/// 次の文字が「~」でただの文字にされるか。
fn is_escaped(before: &str) -> bool {
    (before.len() - before.trim_end_matches('~').len()) % 2 == 1
}

fn read_filter_rule(rule: &Element) -> Option<filter::Rule> {
    let value = rule.attr("val").unwrap_or_default();
    let operator = rule.attr("operator");
    let operator = operator.as_deref().unwrap_or("equal");
    if let Ok(number) = value.trim().parse::<f64>() {
        let op = match operator {
            "equal" => NumberOp::Equal,
            "notEqual" => NumberOp::NotEqual,
            "greaterThan" => NumberOp::Greater,
            "greaterThanOrEqual" => NumberOp::GreaterOrEqual,
            "lessThan" => NumberOp::Less,
            "lessThanOrEqual" => NumberOp::LessOrEqual,
            _ => return None,
        };
        return Some(filter::Rule::Number(op, number));
    }
    let equal = match operator {
        "equal" => true,
        "notEqual" => false,
        _ => return None,
    };
    // 前後だけに「*」があれば「〜を含む」などにする。途中にもあれば、書いてあるとおりに使う。
    let body = value.strip_prefix('*').unwrap_or(&value);
    let start = body.len() < value.len();
    let inner = body.strip_suffix('*').filter(|inner| !is_escaped(inner)).unwrap_or(body);
    let end = inner.len() < body.len();
    let bare = inner.replace("~~", "").replace("~*", "").replace("~?", "");
    if inner.is_empty() || bare.contains(['*', '?']) || (!start && !end) {
        let op = if equal { TextOp::Equal } else { TextOp::NotEqual };
        return Some(filter::Rule::Text(op, value));
    }
    let mut text = String::with_capacity(inner.len());
    let mut letters = inner.chars().peekable();
    while let Some(letter) = letters.next() {
        // 「~」は、次の記号をただの文字にする。
        let next = (letter == '~').then(|| letters.next_if(|c| "~*?".contains(*c))).flatten();
        text.push(next.unwrap_or(letter));
    }
    let op = match (equal, start, end) {
        (true, true, true) => TextOp::Contains,
        (false, true, true) => TextOp::NotContains,
        (true, false, true) => TextOp::StartsWith,
        (true, true, false) => TextOp::EndsWith,
        _ => return Some(filter::Rule::Text(TextOp::NotEqual, value)),
    };
    Some(filter::Rule::Text(op, text))
}

// ---- 条件付き書式と入力規則 ----

/// 決まりを読むときに見るもの。
pub struct Source<'a> {
    pub styles: &'a Styles,
    pub tables: &'a [TableRef],
    pub sheet: usize,
    pub names: &'a [String],
}

/// シートの後ろの部分から読んだ決まり。
#[derive(Default)]
pub struct ReadRules {
    pub conditions: Vec<condition::Rule>,
    pub validations: validation::Rules,
    pub unknown_conditions: usize,
    pub unknown_validations: usize,
}

impl Source<'_> {
    pub fn read(&self, tail: &[Element]) -> ReadRules {
        let mut found = ReadRules::default();
        let extension = find(tail, "extLst");
        for list in tail.iter().filter(|e| e.local() == "conditionalFormatting") {
            let areas = list.attr("sqref").map(|text| areas_of(&text)).unwrap_or_default();
            for rule in list.elements().filter(|rule| rule.local() == "cfRule") {
                match self.rule(rule, &areas, extension) {
                    Some(rule) => found.conditions.push(rule),
                    None => found.unknown_conditions += 1,
                }
            }
        }
        let mut validations: Vec<&Element> =
            find(tail, "dataValidations").into_iter().flat_map(Element::elements).collect();
        for ext in extension.into_iter().flat_map(Element::elements) {
            let list = ext.child("dataValidations").into_iter().flat_map(Element::elements);
            validations.extend(list);
            // 普通の決まりと対になっていない拡張だけの決まり（アイコンなど）。
            let lists = ext.child("conditionalFormattings").into_iter().flat_map(Element::elements);
            let rules = lists.flat_map(Element::elements).filter(|rule| rule.local() == "cfRule");
            found.unknown_conditions +=
                rules.filter(|rule| rule.attr("type").as_deref() != Some("dataBar")).count();
        }
        for element in validations.into_iter().filter(|e| e.local() == "dataValidation") {
            match self.validation(element) {
                Some(entry) => found.validations.load(entry),
                None => found.unknown_validations += 1,
            }
        }
        found
    }

    fn formula(&self, text: &str, at: Pos) -> String {
        from_file(text, self.tables, self.sheet, at)
    }

    /// 1つの決まり。アプリが知らないものは `None`。
    fn rule(
        &self,
        rule: &Element,
        areas: &[Area],
        extension: Option<&Element>,
    ) -> Option<condition::Rule> {
        let at = areas
            .iter()
            .map(|area| area.first)
            .reduce(|a, b| Pos::new(a.row.min(b.row), a.column.min(b.column)))?;
        let formulas: Vec<String> = rule
            .elements()
            .filter(|child| child.local() == "formula")
            .map(|formula| formula.text())
            .collect();
        // 書いてある数式を、そのまま条件として使う。
        let by_formula = || Some(Condition::Formula(self.formula(formulas.first()?, at)));
        let format = || {
            let look = number(rule, "dxfId").and_then(|id| self.styles.condition(id));
            look.cloned().unwrap_or_default()
        };
        let text = rule.attr("text");
        let by_text = |op| match &text {
            Some(query) => Some(Condition::Text { op, query: query.clone() }),
            None => by_formula(),
        };
        let condition = match rule.attr("type")?.as_str() {
            "cellIs" => {
                let op = read_operator(&rule.attr("operator")?)?;
                let first = formulas.first()?.trim().parse::<f64>();
                let second = formulas.get(1).map(|text| text.trim().parse::<f64>());
                match (first, second) {
                    (Ok(first), None) => Condition::Compare { op, first, second: None },
                    (Ok(first), Some(Ok(second))) => {
                        Condition::Compare { op, first, second: Some(second) }
                    }
                    _ => Condition::Formula(self.compare_formula(op, at, &formulas)?),
                }
            }
            "containsText" => by_text(TextMatch::Contains)?,
            "notContainsText" => by_text(TextMatch::NotContains)?,
            "beginsWith" => by_text(TextMatch::StartsWith)?,
            "endsWith" => by_text(TextMatch::EndsWith)?,
            "containsBlanks" => Condition::Blank,
            "notContainsBlanks" => Condition::NotBlank,
            "containsErrors" => Condition::Error,
            "notContainsErrors" => Condition::NotError,
            "duplicateValues" => Condition::Duplicate,
            "uniqueValues" => Condition::Unique,
            "top10" => Condition::Rank(Rank {
                top: !is_on(rule, "bottom"),
                percent: is_on(rule, "percent"),
                count: number(rule, "rank").unwrap_or(10.),
            }),
            "aboveAverage" if rule.attr("stdDev").is_none() => {
                let above = rule.attr("aboveAverage").is_none_or(|on| on == "1" || on == "true");
                Condition::Average(match (above, is_on(rule, "equalAverage")) {
                    (true, false) => Average::Above,
                    (true, true) => Average::AboveOrEqual,
                    (false, false) => Average::Below,
                    (false, true) => Average::BelowOrEqual,
                })
            }
            "expression" | "timePeriod" => by_formula()?,
            "colorScale" => {
                let kind = RuleKind::ColorScale(self.color_scale(rule.child("colorScale")?)?);
                return Some(self.whole(rule, areas, kind));
            }
            "dataBar" => {
                let id = extension_id(rule);
                let more = id.and_then(|id| find_extension(extension?, &id));
                let bar = self.data_bar(rule.child("dataBar")?, more.as_ref())?;
                return Some(self.whole(rule, areas, RuleKind::DataBar(bar)));
            }
            _ => return None,
        };
        Some(self.whole(rule, areas, RuleKind::Format { condition, format: format() }))
    }

    fn whole(&self, rule: &Element, areas: &[Area], kind: RuleKind) -> condition::Rule {
        condition::Rule {
            areas: areas.to_vec(),
            priority: number(rule, "priority").unwrap_or(1),
            stop_if_true: is_on(rule, "stopIfTrue"),
            kind,
        }
    }

    /// セルの番地などと比べる決まりを、1つの数式にする。
    fn compare_formula(&self, op: Compare, at: Pos, formulas: &[String]) -> Option<String> {
        let first = format!("({})", formulas.first()?);
        let text = match op {
            Compare::GreaterThan => format!("{at}>{first}"),
            Compare::GreaterOrEqual => format!("{at}>={first}"),
            Compare::LessThan => format!("{at}<{first}"),
            Compare::LessOrEqual => format!("{at}<={first}"),
            Compare::Equal => format!("{at}={first}"),
            Compare::NotEqual => format!("{at}<>{first}"),
            Compare::Between | Compare::NotBetween => {
                let second = format!("({})", formulas.get(1)?);
                let inside =
                    format!("AND({at}>=MIN({first},{second}),{at}<=MAX({first},{second}))");
                if op == Compare::Between { inside } else { format!("NOT({inside})") }
            }
        };
        Some(self.formula(&text, at))
    }

    fn color_scale(&self, scale: &Element) -> Option<ColorScale> {
        let points: Vec<Threshold> = scale
            .elements()
            .filter(|child| child.local() == "cfvo")
            .map(read_threshold)
            .collect::<Option<_>>()?;
        let colors: Vec<_> = scale
            .elements()
            .filter(|child| child.local() == "color")
            .map(|color| self.styles.palette.read(color).map(to_condition))
            .collect::<Option<_>>()?;
        let stop = |index: usize| {
            Some(ColorStop { threshold: *points.get(index)?, color: *colors.get(index)? })
        };
        match (points.len(), colors.len()) {
            (2, 2) => Some(ColorScale { min: stop(0)?, mid: None, max: stop(1)? }),
            (3, 3) => Some(ColorScale { min: stop(0)?, mid: stop(1), max: stop(2)? }),
            _ => None,
        }
    }

    fn data_bar(&self, bar: &Element, more: Option<&Element>) -> Option<DataBar> {
        let points = |bar: &Element| -> Option<(Threshold, Threshold)> {
            let mut points = bar.elements().filter(|child| child.local() == "cfvo");
            Some((read_threshold(points.next()?)?, read_threshold(points.next()?)?))
        };
        let more = more.and_then(|rule| rule.child("dataBar"));
        let (min, max) = more.and_then(points).or_else(|| points(bar))?;
        let color = self.styles.palette.read(bar.child("color")?)?;
        let negative = more
            .and_then(|more| more.child("negativeFillColor"))
            .and_then(|color| self.styles.palette.read(color));
        Some(DataBar {
            min,
            max,
            color: to_condition(color),
            negative_color: negative.map(to_condition),
        })
    }

    /// 1つの入力規則。アプリが知らないものは `None`。
    fn validation(&self, element: &Element) -> Option<Entry> {
        let areas = match element.attr("sqref") {
            Some(text) => areas_of(&text),
            None => areas_of(&element.child("sqref")?.text()),
        };
        let at = areas
            .iter()
            .map(|area| area.first)
            .reduce(|a, b| Pos::new(a.row.min(b.row), a.column.min(b.column)))?;
        let formula = |name: &str| {
            let formula = element.child(name)?;
            // 拡張の中では、もう1段内側の `f` に書いてある。
            Some(formula.child("f").map_or_else(|| formula.text(), Element::text))
        };
        let first = formula("formula1");
        let op = match element.attr("operator") {
            Some(name) => read_operator(&name)?,
            None => Compare::Between,
        };
        let numbers = || -> Option<(f64, Option<f64>)> {
            let first = first.as_ref()?.trim().parse().ok()?;
            let second = match formula("formula2")
                .filter(|_| matches!(op, Compare::Between | Compare::NotBetween))
            {
                Some(text) => Some(text.trim().parse().ok()?),
                None => None,
            };
            Some((first, second))
        };
        let whole = |(first, second): (f64, Option<f64>)| {
            let whole = |n: f64| (n.fract() == 0. && n.abs() < 9e15).then_some(n as i64);
            Some((whole(first)?, second.map_or(Some(None), |n| whole(n).map(Some))?))
        };
        let kind = match element.attr("type")?.as_str() {
            "list" => Kind::List(self.list(first.as_ref()?)?),
            "whole" => {
                let (first, second) = numbers().and_then(whole)?;
                Kind::Integer { op, first, second }
            }
            "decimal" => {
                let (first, second) = numbers()?;
                Kind::Decimal { op, first, second }
            }
            "date" => {
                let (first, second) = numbers()?;
                Kind::Date { op, first, second }
            }
            "time" => {
                let (first, second) = numbers()?;
                Kind::Time { op, first, second }
            }
            "textLength" => {
                let (first, second) = numbers().and_then(whole)?;
                let size = |n: i64| usize::try_from(n).ok();
                let second = second.map_or(Some(None), |n| size(n).map(Some))?;
                Kind::TextLength { op, first: size(first)?, second }
            }
            "custom" => Kind::Formula(self.formula(first.as_ref()?, at)),
            _ => return None,
        };
        let message = |shown: &str, title: &str, body: &str| {
            let text = |name| unescape_control(&element.attr(name).unwrap_or_default());
            let message = Message { title: text(title), body: text(body) };
            let empty = message.title.is_empty() && message.body.is_empty();
            (is_on(element, shown) && !empty).then_some(message)
        };
        let severity = match element.attr("errorStyle").as_deref() {
            Some("warning") => Severity::Warning,
            Some("information") => Severity::Info,
            // 知らせないと決めてある規則は、止めない。
            _ if !is_on(element, "showErrorMessage") => Severity::Info,
            _ => Severity::Stop,
        };
        Some(Entry {
            areas,
            rule: validation::Rule {
                kind,
                allow_blank: is_on(element, "allowBlank"),
                prompt: message("showInputMessage", "promptTitle", "prompt"),
                error: message("showErrorMessage", "errorTitle", "error"),
                severity,
            },
        })
    }

    fn list(&self, text: &str) -> Option<ListSource> {
        let text = text.trim();
        if let Some(inner) = text.strip_prefix('"').and_then(|text| text.strip_suffix('"')) {
            let inner = inner.replace("\"\"", "\"");
            return Some(ListSource::Inline(
                inner.split(',').map(|item| item.trim().to_owned()).collect(),
            ));
        }
        if text == "#REF!" {
            return Some(ListSource::Invalid);
        }
        let found = read_reference(text, self.names)?;
        // 「$」のない範囲は、セルごとに指す先が変わる。
        let sheet = found.sheet.and_then(|sheet| self.names.get(sheet)).cloned();
        found.fixed.then_some(ListSource::Range { sheet, area: found.area })
    }
}

fn read_operator(name: &str) -> Option<Compare> {
    Some(match name {
        "greaterThan" => Compare::GreaterThan,
        "greaterThanOrEqual" => Compare::GreaterOrEqual,
        "lessThan" => Compare::LessThan,
        "lessThanOrEqual" => Compare::LessOrEqual,
        "equal" => Compare::Equal,
        "notEqual" => Compare::NotEqual,
        "between" => Compare::Between,
        "notBetween" => Compare::NotBetween,
        _ => return None,
    })
}

fn operator_name(op: Compare) -> &'static str {
    match op {
        Compare::GreaterThan => "greaterThan",
        Compare::GreaterOrEqual => "greaterThanOrEqual",
        Compare::LessThan => "lessThan",
        Compare::LessOrEqual => "lessThanOrEqual",
        Compare::Equal => "equal",
        Compare::NotEqual => "notEqual",
        Compare::Between => "between",
        Compare::NotBetween => "notBetween",
    }
}

fn read_threshold(point: &Element) -> Option<Threshold> {
    let inner = point.child("f").map(Element::text);
    let value = || point.attr("val").or(inner)?.trim().parse::<f64>().ok();
    Some(match point.attr("type")?.as_str() {
        "min" => Threshold::Min,
        "max" => Threshold::Max,
        "autoMin" | "autoMax" => Threshold::Auto,
        "num" => Threshold::Number(value()?),
        "percent" => Threshold::Percent(value()?),
        "percentile" => Threshold::Percentile(value()?),
        _ => return None,
    })
}

/// 普通の置き場所に書く境目。自動は、古い決まりにある最小・最大で書く。
fn write_threshold(point: Element, threshold: Threshold, high: bool) -> Element {
    let (kind, value) = match threshold {
        Threshold::Auto => (if high { "max" } else { "min" }, None),
        Threshold::Min => ("min", None),
        Threshold::Max => ("max", None),
        Threshold::Number(value) => ("num", Some(value)),
        Threshold::Percent(value) => ("percent", Some(value)),
        Threshold::Percentile(value) => ("percentile", Some(value)),
    };
    let mut point = point.with("type", kind);
    point.set_attr("val", value.map(plain).as_deref());
    point
}

/// 拡張の置き場所に書く、データバーの細かな見え方。
fn write_bar(bar: &DataBar, id: &str, areas: &[Area]) -> Element {
    let mut inner = Element::new("x14:dataBar")
        .with("minLength", "0")
        .with("maxLength", "100")
        .with("gradient", "0");
    for (threshold, high) in [(bar.min, false), (bar.max, true)] {
        let mut point = write_threshold(Element::new("x14:cfvo"), threshold, high);
        if threshold == Threshold::Auto {
            point.set_attr("type", Some(if high { "autoMax" } else { "autoMin" }));
        }
        if let Some(value) = point.attr("val") {
            point.set_attr("val", None);
            child(&mut point, with_text("xm:f", &value));
        }
        child(&mut inner, point);
    }
    let negative = hex(from_condition(bar.negative_color.unwrap_or(bar.color)));
    child(&mut inner, Element::new("x14:negativeFillColor").with("rgb", &negative));
    child(&mut inner, Element::new("x14:axisColor").with("rgb", "FF7F7F7F"));
    let mut rule = Element::new("x14:cfRule").with("type", "dataBar").with("id", id);
    child(&mut rule, inner);
    let mut list = Element::new("x14:conditionalFormatting").with("xmlns:xm", XM);
    child(&mut list, rule);
    child(&mut list, with_text("xm:sqref", &join_areas(areas)));
    list
}

/// 普通の決まりから、拡張の決まりを指す番号。
fn extension_id(rule: &Element) -> Option<String> {
    let mut found = rule.child("extLst")?.elements().filter_map(|ext| ext.child("id"));
    found.next().map(|id| id.text().trim().to_owned())
}

fn find_extension(extension: &Element, id: &str) -> Option<Element> {
    extension
        .elements()
        .filter_map(|ext| ext.child("conditionalFormattings"))
        .flat_map(Element::elements)
        .flat_map(Element::elements)
        .find(|rule| rule.local() == "cfRule" && rule.attr("id").as_deref() == Some(id))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xlsx::xml::Document;

    #[test]
    fn widths_match_excel() {
        // 游ゴシック 11 と Calibri 11 で、Excel が見せる px。
        assert_eq!(to_px(9., 8.), 72.);
        assert_eq!(to_px(9.140625, 7.), 64.);
        assert_eq!(to_px(20.7109375, 7.), 145.);
        for px in 1..600 {
            for digit in [6., 7., 8., 9.] {
                assert_eq!(to_px(from_px(px as f32, digit), digit), px as f32);
            }
        }
        assert_eq!(read_defaults(None, 8.).default_width(), 72.);
        assert_eq!(read_defaults(None, 7.).default_width(), 64.);
    }

    #[test]
    fn references_are_read() {
        let names = ["売上".to_owned(), "A B".to_owned()];
        let read = |text| {
            let found = read_reference(text, &names)?;
            Some((found.sheet, found.area.to_string(), found.fixed))
        };
        assert_eq!(read("売上!$A$1:$B$2"), Some((Some(0), "A1:B2".into(), true)));
        assert_eq!(read("'A B'!C3"), Some((Some(1), "C3".into(), false)));
        assert_eq!(read("$A$1"), Some((None, "A1".into(), true)));
        for wrong in ["ない!$A$1", "(売上!$A$1,売上!$B$1)", "名前", "[1]売上!$A$1", "A1+1"]
        {
            assert_eq!(read(wrong), None, "{wrong}");
        }
        assert_eq!(write_reference(Some("A B"), Area::parse("A1:B2").unwrap()), "'A B'!$A$1:$B$2");
    }

    #[test]
    fn filter_conditions_are_read() {
        let text = "<autoFilter ref=\"A1:E9\"><filterColumn colId=\"0\"><filters blank=\"1\">\
            <filter val=\"a\"/></filters></filterColumn><filterColumn colId=\"1\"><customFilters \
            and=\"1\"><customFilter operator=\"greaterThan\" val=\"3\"/><customFilter \
            operator=\"notEqual\" val=\"*x~*y*\"/></customFilters></filterColumn><filterColumn \
            colId=\"2\"><top10 top=\"0\" percent=\"1\" val=\"25\"/></filterColumn><filterColumn \
            colId=\"3\"><colorFilter dxfId=\"0\"/></filterColumn></autoFilter>";
        let found = read_filter(&Document::parse(text).unwrap().root).unwrap();
        assert_eq!(found.unknown, 1);
        assert_eq!(
            found.filter.condition(1),
            Some(&filter::Condition::Values(["".to_owned(), "a".to_owned()].into()))
        );
        assert_eq!(
            found.filter.condition(2),
            Some(&filter::Condition::Custom {
                first: filter::Rule::Number(NumberOp::Greater, 3.),
                second: Some((
                    Join::And,
                    filter::Rule::Text(TextOp::NotContains, "x*y".to_owned())
                )),
            })
        );
        assert_eq!(
            found.filter.condition(3),
            Some(&filter::Condition::TopBottom { top: false, count: 25, percent: true })
        );
    }
}
