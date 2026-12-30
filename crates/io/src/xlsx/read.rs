//! xlsx を開いて、ブックを作る。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::Event;
use rust_crisp_sheet_core::chart::Chart;
use rust_crisp_sheet_core::figure::Picture;
use rust_crisp_sheet_core::load::{FormulaInput, Name, SheetInput, Target};
use rust_crisp_sheet_core::refs::{rewrite, translate};
use rust_crisp_sheet_core::style::{CellStyle, Merges, StyleSheet};
use rust_crisp_sheet_core::table::Table as ShownTable;
use rust_crisp_sheet_core::{
    Area, Axis, Book, Cell, ChartId, ColumnKind, Pos, SheetExtras, Sizes, Value, validation,
};

use super::blocks::{Feed, RowStream};
use super::cells::{read_strings, unescape_control};
use super::chart::{Context, Grid, chart_relation, has_chart, read_anchor, read_chart};
use super::figure::{FigurePart, is_unknown, picture_of, picture_relation, read_figure};
use super::formula::{TableRef, from_file};
use super::note::{read_notes, read_persons};
use super::package::{Bytes, Package};
use super::print;
use super::sheet::{
    ReadFilter, ReadRules, Source, height_px, read_columns, read_defaults, read_filter,
    read_frozen, read_merges,
};
use super::styles::Styles;
use super::xml::Element;
use crate::error::{Error, Result, Watch};

/// 元のファイルと、その中のシートの場所。保存のときの下敷きにする。
#[derive(Clone, Debug)]
pub struct Template {
    pub(super) bytes: Bytes,
    pub(super) workbook: String,
    /// ブックのシートの順に並ぶ。
    pub(super) sheets: Vec<SheetPart>,
    pub(super) tables: Vec<TablePart>,
    pub(super) charts: Vec<ChartPart>,
    pub(super) figures: Vec<FigurePart>,
    pub(super) pivots: Vec<PivotPart>,
    /// ブックの内容が、すべて `bytes` にあるか。
    pub(super) complete: bool,
}

#[derive(Clone, Debug)]
pub(super) struct SheetPart {
    pub part: String,
}

/// ファイルにあったピボットテーブル。
#[derive(Clone, Debug)]
pub(super) struct PivotPart {
    /// 置いたシートの、ファイルでの番号。
    pub sheet: usize,
    pub part: String,
    /// 元の表の写し。
    pub cache: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct TablePart {
    pub part: String,
    pub table: TableRef,
    /// 絞り込みを、シートのフィルターとして見せているか。
    pub filtered: bool,
}

/// ファイルにあったグラフのうち、アプリが描けるもの。
#[derive(Clone, Debug)]
pub(super) struct ChartPart {
    pub id: ChartId,
    /// グラフを置いたシートの、ファイルでの番号。
    pub sheet: usize,
    /// 図の部品の中で、何番目の要素か。
    pub anchor: usize,
    pub relation: String,
    pub part: String,
}

pub struct Opened {
    pub book: Book,
    pub template: Template,
    pub notes: Vec<String>,
}

/// ブックの部品の名前を探す。
pub(super) fn find_workbook(package: &mut Package) -> Result<String> {
    let entry = package.relations("")?.into_iter().find(|r| r.kind == "officeDocument");
    let part = entry
        .and_then(|relation| relation.target)
        .ok_or_else(|| Error::Damaged("ブックの場所がわかりません".into()))?;
    if part.to_lowercase().ends_with(".bin") {
        return Err(Error::Unsupported(
            "バイナリ形式（.xlsb）には対応していません。.xlsx で保存し直してください",
        ));
    }
    if !part.to_lowercase().ends_with(".xml") || !package.has(&part) {
        return Err(Error::Unsupported("Excel のファイル（.xlsx）ではありません"));
    }
    Ok(part)
}

pub fn open(bytes: Bytes, watch: &Watch) -> Result<Opened> {
    let mut package = Package::open(bytes.clone())?;
    let workbook = find_workbook(&mut package)?;
    let document = package.document(&workbook)?;
    let root = &document.root;
    if root.local() != "workbook" {
        return Err(Error::Unsupported("Excel のファイル（.xlsx）ではありません"));
    }
    let relations = package.relations(&workbook)?;
    let part_of =
        |kind: &str| relations.iter().find(|r| r.kind == kind).and_then(|r| r.target.clone());
    let mut notes = Vec::new();
    let dates_1904 = root
        .child("workbookPr")
        .and_then(|element| element.attr("date1904"))
        .is_some_and(|on| matches!(on.as_str(), "1" | "true"));
    if dates_1904 {
        notes.push("1904年から数える日付のファイルです。日付が4年ずれて見えます".to_owned());
    }

    // シートの一覧。表のないもの（グラフだけのシートなど）は、残すだけにする。
    let mut sheets = Vec::new();
    let mut names = Vec::new();
    // ファイルの中での番号から、ブックの中での番号を引く。
    let mut index_in_book = Vec::new();
    for sheet in root.child("sheets").into_iter().flat_map(Element::elements) {
        let name = sheet.attr("name").unwrap_or_default();
        let id = sheet.attr_local(true, "id");
        let relation = relations.iter().find(|r| Some(&r.id) == id.as_ref());
        let part = relation.and_then(|r| r.target.clone());
        match (relation, part) {
            (Some(relation), Some(part)) if relation.kind == "worksheet" => {
                index_in_book.push(Some(sheets.len()));
                sheets.push(SheetPart { part });
                names.push(name);
            }
            _ => {
                index_in_book.push(None);
                notes.push(format!("「{name}」は表のないシートなので、見せずに残します"));
            }
        }
    }
    if sheets.is_empty() {
        return Err(Error::Damaged("表のシートがありません".into()));
    }

    let mut tables: Vec<TablePart> = Vec::new();
    let mut looks = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        for relation in package.relations(&sheet.part)? {
            if let (true, Some(part)) = (relation.kind == "table", relation.target) {
                let root = package.document(&part)?.root;
                let Some(table) = read_table(&root, index, &names[index]) else { continue };
                let filter = root.child("autoFilter").and_then(read_filter).filter(|read| {
                    table.header && (read.filter.has_conditions() || !read.dates.is_empty())
                });
                looks.push((show_table(&root, &table, &part, looks.len() as u32 + 1), filter));
                tables.push(TablePart { part, table, filtered: false });
            }
        }
    }
    let known: Vec<TableRef> = tables.iter().map(|part| part.table.clone()).collect();

    let strings = match part_of("sharedStrings").filter(|part| package.has(part)) {
        Some(part) => read_strings(package.stream(&part)?)?,
        None => Vec::new(),
    };
    watch.step(0.15)?;
    let theme = match part_of("theme").filter(|part| package.has(part)) {
        Some(part) => package.read(&part).ok(),
        None => None,
    };
    let styles = match part_of("styles").filter(|part| package.has(part)) {
        Some(part) => Styles::read(Some(&package.read(&part)?), theme.as_deref())?,
        None => Styles::read(None, theme.as_deref())?,
    };

    let defined = root.child("definedNames").into_iter().flat_map(Element::elements);
    let mut book_names = Vec::new();
    for element in defined {
        let Some(name) = element.attr("name").filter(|name| !name.starts_with("_xlnm.")) else {
            continue;
        };
        let scope = match element.attr("localSheetId") {
            None => None,
            Some(index) => {
                let index = index.parse().ok().and_then(|index: usize| index_in_book.get(index));
                match index {
                    Some(Some(index)) => Some(*index),
                    _ => continue,
                }
            }
        };
        let target = read_target(&element.text(), &names);
        let raw = element.text();
        let origin = Some((name.clone(), scope));
        book_names.push(Name { name, scope, target, raw, origin, ..Name::default() });
    }

    let mut inputs = Vec::new();
    let mut settings = Vec::new();
    let share = 0.6 / sheets.len() as f32;
    for (index, sheet) in sheets.iter().enumerate() {
        let done = 0.15 + share * index as f32;
        let source = SheetSource {
            index,
            strings: &strings,
            styles: &styles,
            tables: &known,
            names: &names,
        };
        let (mut input, setting) = source.read(&mut package, &sheet.part, watch, done)?;
        settings.push(setting);
        input.name.clone_from(&names[index]);
        inputs.push(input);
        watch.step(done + share)?;
    }
    drop(strings);
    // シートのフィルターがなければ、テーブルの絞り込みを見せる。
    for (part, (table, filter)) in tables.iter_mut().zip(&mut looks) {
        let setting = &mut settings[part.table.sheet];
        if setting.filter.is_none()
            && let Some(read) = filter.take_if(|read| read.filter.area() == table.filter_area())
        {
            setting.filter = Some(read);
            part.filtered = true;
        }
    }
    let mut book = Book::load(inputs, book_names)?;
    let mut unknown = [0; 3];
    let mut extras = Vec::new();
    for (index, setting) in settings.into_iter().enumerate() {
        unknown[0] += setting.rules.unknown_conditions;
        unknown[1] += setting.rules.unknown_validations;
        unknown[2] += setting.filter.as_ref().map_or(0, |filter| filter.unknown);
        extras.push(setting.finish(&book, index));
    }
    let persons = read_persons(&mut package, &workbook);
    for (extras, sheet) in extras.iter_mut().zip(&sheets) {
        extras.notes = Arc::new(read_notes(&mut package, &sheet.part, &persons));
    }
    for (part, (table, _)) in tables.iter().zip(looks) {
        Arc::make_mut(&mut extras[part.table.sheet].tables).push(table);
    }
    // 印刷の範囲と、繰り返す行と列。
    for element in root.child("definedNames").into_iter().flat_map(Element::elements) {
        let home = element.attr("localSheetId").and_then(|index| index.parse::<usize>().ok());
        let Some(Some(sheet)) = home.and_then(|home| index_in_book.get(home)) else { continue };
        let setup = Arc::make_mut(&mut extras[*sheet].print);
        match element.attr("name").as_deref() {
            Some(print::PRINT_AREA) => setup.areas = print::read_areas(&element.text(), &names),
            Some(print::PRINT_TITLES) => {
                let titles = print::read_titles(&element.text(), &names);
                (setup.title_rows, setup.title_columns) = titles;
            }
            _ => {}
        }
    }
    book.load_extras(extras.clone(), Vec::new());
    let (mut charts, unknown_charts) = read_charts(&mut package, &sheets, &book, &names, &styles)?;
    let list = charts.iter().map(|(_, chart)| chart.clone()).collect();
    let (figures, unknown_figures) =
        read_figures(&mut package, &sheets, &book, &styles, &mut extras)?;
    let pivots = read_pivots(&mut package, &workbook, &sheets, &book, &styles, &mut extras)?;
    let ids = book.load_extras(extras, list);
    for ((part, _), id) in charts.iter_mut().zip(ids) {
        part.id = id;
    }
    let charts = charts.into_iter().map(|(part, _)| part).collect();
    let unknown = [unknown[0], unknown[1], unknown[2], unknown_charts, unknown_figures];
    let kinds = ["条件付き書式", "入力規則", "絞り込みの条件", "グラフ", "画像や図形"];
    for (kind, count) in kinds.into_iter().zip(unknown).filter(|(_, count)| *count > 0) {
        notes.push(format!("見せられない{kind}が{count}個あります。ファイルにはそのまま残します"));
    }
    let kept: usize = (0..sheets.len()).map(|sheet| book.kept(sheet).count()).sum();
    if kept > 0 {
        notes.push(format!(
            "計算できない数式が{kept}個あります。ファイルに残っていた結果を見せ、数式もそのまま残します"
        ));
    }
    watch.step(1.)?;
    let template =
        Template { bytes, workbook, sheets, tables, charts, figures, pivots, complete: true };
    Ok(Opened { book, template, notes })
}

/// ピボットテーブルを集める。元の表を探すので、テーブルを読んだ後に呼ぶ。
fn read_pivots(
    package: &mut Package,
    workbook: &str,
    sheets: &[SheetPart],
    book: &Book,
    styles: &Styles,
    extras: &mut [SheetExtras],
) -> Result<Vec<PivotPart>> {
    let mut found = Vec::new();
    // スライサーは元の表の写しを名指しするので、写しを作り直せない。
    let relations = package.relations(workbook)?;
    let has_slicers =
        relations.iter().any(|r| matches!(r.kind.as_str(), "slicerCache" | "timelineCache"));
    for (sheet, source) in sheets.iter().enumerate() {
        for relation in package.relations(&source.part)? {
            let Some(part) = relation.target.filter(|part| package.has(part)) else { continue };
            if relation.kind != "pivotTable" {
                continue;
            }
            let Ok(document) = package.document(&part) else { continue };
            let cache = package.relations(&part)?.into_iter();
            let cache = cache.filter(|r| r.kind == "pivotCacheDefinition").find_map(|r| r.target);
            let cache = cache.filter(|cache| package.has(cache));
            let root = cache.as_ref().and_then(|cache| package.document(cache).ok());
            let known = (extras[sheet].pivots.len() as u32 + 1, part.as_str(), has_slicers);
            let root = root.as_ref().map(|document| &document.root);
            let pivot = super::pivot::read_pivot(&document.root, root, book, styles, known);
            if let Some(pivot) = pivot {
                Arc::make_mut(&mut extras[sheet].pivots).push(pivot);
                found.push(PivotPart { sheet, part, cache });
            }
        }
    }
    Ok(found)
}

/// 名前の内容。1つの範囲か、値だけを計算に使う。
fn read_target(text: &str, sheets: &[String]) -> Target {
    if let Ok(number) = text.parse::<f64>() {
        return Target::Value(Value::Number(number));
    }
    if let Some(inner) = text.strip_prefix('"').and_then(|text| text.strip_suffix('"'))
        && !inner.replace("\"\"", "").contains('"')
    {
        return Target::Value(Value::Text(inner.replace("\"\"", "\"")));
    }
    match text {
        "TRUE" => return Target::Value(Value::Bool(true)),
        "FALSE" => return Target::Value(Value::Bool(false)),
        _ => {}
    }
    let mut found = None;
    let rest = rewrite(text, |reference| {
        let sheet = reference.sheet.as_ref().and_then(|name| {
            sheets.iter().position(|sheet| sheet.to_lowercase() == name.to_lowercase())
        });
        // 「$」のない参照は、使うセルの場所によって指す先が変わる。
        let fixed = reference.shape.and_then(|shape| {
            shape.map(|row| row.fixed.then_some(row), |column| column.fixed.then_some(column))
        });
        if let (Some(sheet), Some(shape), false, None, None) =
            (sheet, fixed, reference.external, reference.last_sheet, &found)
        {
            found = Some((sheet, Area::from(shape)));
            return Some(String::new());
        }
        Some("?".to_owned())
    });
    match found {
        Some((sheet, area)) if rest.is_empty() => Target::Area(sheet, area),
        _ => Target::Unsupported,
    }
}

pub(super) fn read_table(root: &Element, sheet: usize, sheet_name: &str) -> Option<TableRef> {
    let count = |name: &str, usual: u32| {
        root.attr(name).and_then(|count| count.parse().ok()).unwrap_or(usual)
    };
    let columns = root.child("tableColumns")?.elements();
    Some(TableRef {
        name: root.attr("displayName").or_else(|| root.attr("name"))?,
        sheet,
        sheet_name: sheet_name.to_owned(),
        area: Area::parse(&root.attr("ref")?)?,
        header: count("headerRowCount", 1) > 0,
        totals: count("totalsRowCount", 0) > 0,
        columns: columns
            .map(|column| unescape_control(&column.attr("name").unwrap_or_default()))
            .collect(),
    })
}

/// 画面に見せるテーブル。
fn show_table(root: &Element, table: &TableRef, part: &str, id: u32) -> ShownTable {
    let info = root.child("tableStyleInfo");
    let on = |name: &str| {
        let value = info.and_then(|info| info.attr(name));
        value.is_some_and(|value| matches!(value.as_str(), "1" | "true"))
    };
    ShownTable {
        header: table.header,
        totals: table.totals,
        style: info.and_then(|info| info.attr("name")),
        row_stripes: on("showRowStripes"),
        column_stripes: on("showColumnStripes"),
        first_column: on("showFirstColumn"),
        last_column: on("showLastColumn"),
        origin: Some(part.to_owned()),
        ..ShownTable::new(id, table.name.clone(), table.area)
    }
}

/// 共有された数式を、それぞれのセルの数式にするための記録。
#[derive(Default)]
pub(super) struct Shared(HashMap<u32, (Pos, String)>);

impl Shared {
    /// セルに書かれた数式。ファイルの書き方のまま。数式がなければ `None`。
    pub fn text(&mut self, at: Pos, formula: &super::cells::RawFormula) -> Option<String> {
        if formula.kind == "dataTable" {
            return None;
        }
        match (formula.kind.as_str(), formula.shared) {
            ("shared", Some(index)) if formula.text.is_empty() => {
                let (from, text) = self.0.get(&index)?;
                Some(translate(text, *from, at))
            }
            ("shared", Some(index)) => {
                self.0.insert(index, (at, formula.text.clone()));
                Some(formula.text.clone())
            }
            _ => Some(formula.text.clone()).filter(|text| !text.is_empty()),
        }
    }
}

/// 図の部品から、描けるグラフを集める。描けないグラフの数も返す。
fn read_charts(
    package: &mut Package,
    sheets: &[SheetPart],
    book: &Book,
    names: &[String],
    styles: &Styles,
) -> Result<(Vec<(ChartPart, Chart)>, usize)> {
    let mut found = Vec::new();
    let mut unknown = 0;
    for (sheet, part) in sheets.iter().enumerate() {
        let drawing = package.relations(&part.part)?.into_iter().find(|r| r.kind == "drawing");
        let Some(drawing) = drawing.and_then(|r| r.target).filter(|part| package.has(part)) else {
            continue;
        };
        // 図が壊れていても、表は見せる。
        let Ok(document) = package.document(&drawing) else { continue };
        let relations = package.relations(&drawing)?;
        let hidden_rows = book.hidden_rows(sheet);
        let grid = Grid { sizes: book.sizes(sheet), hidden_rows: &hidden_rows };
        let context = Context { names, sheet, palette: &styles.palette };
        for (index, anchor) in document.root.elements().enumerate() {
            let mut read = || {
                let id = chart_relation(anchor)?;
                let relation = relations.iter().find(|r| r.id == id && r.kind == "chart")?;
                let part = relation.target.clone().filter(|part| package.has(part))?;
                let mut chart = read_chart(&package.document(&part).ok()?.root, &context)?;
                chart.placement = read_anchor(anchor, &grid)?;
                let id = ChartId::default();
                let relation = relation.id.clone();
                Some((ChartPart { id, sheet, anchor: index, relation, part }, chart))
            };
            match read() {
                Some(chart) => found.push(chart),
                None => unknown += usize::from(has_chart(anchor)),
            }
        }
    }
    Ok((found, unknown))
}

/// 図の部品から、直せる画像と図形を集める。直せないものの数も返す。
fn read_figures(
    package: &mut Package,
    sheets: &[SheetPart],
    book: &Book,
    styles: &Styles,
    extras: &mut [SheetExtras],
) -> Result<(Vec<FigurePart>, usize)> {
    let mut found = Vec::new();
    let mut unknown = 0;
    // 同じ画像は、1つだけ持つ。
    let mut pictures: BTreeMap<String, Option<Picture>> = BTreeMap::new();
    for (sheet, part) in sheets.iter().enumerate() {
        let drawing = package.relations(&part.part)?.into_iter().find(|r| r.kind == "drawing");
        let Some(drawing) = drawing.and_then(|r| r.target).filter(|part| package.has(part)) else {
            continue;
        };
        let Ok(document) = package.document(&drawing) else { continue };
        let relations = package.relations(&drawing)?;
        let hidden_rows = book.hidden_rows(sheet);
        let grid = Grid { sizes: book.sizes(sheet), hidden_rows: &hidden_rows };
        for (anchor, element) in document.root.elements().enumerate() {
            if has_chart(element) {
                continue;
            }
            let relation = picture_relation(element);
            let target = relations
                .iter()
                .find(|r| r.kind == "image" && Some(&r.id) == relation.as_ref())
                .and_then(|r| r.target.clone())
                .filter(|part| package.has(part));
            let picture = target.and_then(|part| {
                pictures
                    .entry(part)
                    .or_insert_with_key(|part| picture_of(package.read_bytes(part).ok()?))
                    .clone()
            });
            match read_figure(element, anchor, picture.as_ref(), &grid, &styles.palette) {
                Some(figure) => {
                    Arc::make_mut(&mut extras[sheet].figures).push(figure);
                    found.push(FigurePart { sheet, anchor, relation, picture });
                }
                None => unknown += usize::from(is_unknown(element)),
            }
        }
    }
    Ok((found, unknown))
}

/// 計算した値がそろってから、ブックに入れる設定。
struct Settings {
    extras: SheetExtras,
    /// ファイルで隠してある行。
    hidden: BTreeSet<u32>,
    filter: Option<ReadFilter>,
    rules: ReadRules,
}

impl Settings {
    fn finish(self, book: &Book, sheet: usize) -> SheetExtras {
        let mut extras = self.extras;
        let mut hidden = self.hidden;
        if let Some(mut read) = self.filter {
            read.expand_dates(book, sheet);
            // 条件で隠れる行は、条件を変えれば出てくる。残りは、手で隠した行として持つ。
            for row in read.filter.hidden_rows(book, sheet) {
                hidden.remove(&row);
            }
            extras.filter = Some(Arc::new(read.filter));
        }
        for row in hidden {
            extras.sizes.set_hidden(Axis::Rows, row, row, true);
        }
        extras.conditions = Arc::new(self.rules.conditions);
        extras.validations = Arc::new(self.rules.validations);
        extras
    }
}

/// 行とセルから集める設定。
struct RowSettings {
    sizes: Sizes,
    hidden: BTreeSet<u32>,
    usual: Arc<CellStyle>,
    columns: BTreeMap<u32, Arc<CellStyle>>,
    rows: BTreeMap<u32, Arc<CellStyle>>,
    cells: BTreeMap<Pos, Arc<CellStyle>>,
}

struct SheetSource<'a> {
    index: usize,
    strings: &'a [String],
    styles: &'a Styles,
    tables: &'a [TableRef],
    names: &'a [String],
}

impl SheetSource<'_> {
    fn read(
        &self,
        package: &mut Package,
        part: &str,
        watch: &Watch,
        done: f32,
    ) -> Result<(SheetInput, Settings)> {
        let mut reader = Reader::from_reader(Feed::new(package.stream(part)?));
        let mut buffer = Vec::new();
        let mut input = SheetInput::default();
        let digit = self.styles.digit_width();
        let mut inside = false;
        // 表の前と後ろの要素。
        let (mut head, mut tail) = (Vec::new(), Vec::new());
        let mut found: Option<RowSettings> = None;
        loop {
            buffer.clear();
            let event = reader.read_event_into(&mut buffer)?;
            let (start, empty) = match &event {
                Event::Start(start) => (start, false),
                Event::Empty(start) => (start, true),
                Event::Eof => break,
                _ => continue,
            };
            if !inside {
                inside = true;
                continue;
            }
            if start.local_name().as_ref() == "sheetData" && found.is_none() {
                let find = |name| head.iter().find(|element: &&Element| element.local() == name);
                let mut sizes = read_defaults(find("sheetFormatPr"), digit);
                let columns = read_columns(find("cols"), digit, self.styles, &mut sizes);
                input.kinds.extend(columns.text.iter().map(|column| (*column, ColumnKind::Text)));
                let mut settings = RowSettings {
                    sizes,
                    hidden: BTreeSet::new(),
                    usual: self.styles.look(0),
                    columns: columns.styles,
                    rows: BTreeMap::new(),
                    cells: BTreeMap::new(),
                };
                if !empty {
                    let name = start.name().as_ref().to_owned();
                    let rows = RowStream::new(&mut reader, &name, false);
                    self.read_rows(rows, &mut input, &mut settings, watch, done)?;
                }
                found = Some(settings);
                continue;
            }
            let start = start.to_owned();
            let element = if empty {
                Element::from_empty(&start)
            } else {
                Element::read(&mut reader, &start)?
            };
            if found.is_some() { tail.push(element) } else { head.push(element) }
        }
        let found = found.ok_or_else(|| Error::Damaged(format!("{part} に表がありません")))?;
        let find = |list: &[Element], name: &str| {
            list.iter().find(|element| element.local() == name).cloned()
        };
        let source = Source {
            styles: self.styles,
            tables: self.tables,
            sheet: self.index,
            names: self.names,
        };
        let mut merges = Merges::new();
        for area in read_merges(find(&tail, "mergeCells").as_ref()) {
            // 重なった結合は、Excel でも開けない。先に書いてあるほうだけを使う。
            let _ = merges.add(area);
        }
        let extras = SheetExtras {
            style: StyleSheet::load(found.usual, found.columns, found.rows, found.cells),
            merges,
            filter: None,
            frozen: read_frozen(find(&head, "sheetViews").as_ref()),
            conditions: Arc::default(),
            validations: Arc::new(validation::Rules::default()),
            sizes: found.sizes,
            notes: Arc::default(),
            tables: Arc::default(),
            print: Arc::new(print::read_print(&head, &tail)),
            figures: Arc::default(),
            pivots: Arc::default(),
        };
        let filter = find(&tail, "autoFilter").as_ref().and_then(read_filter);
        let rules = source.read(&tail);
        Ok((input, Settings { extras, hidden: found.hidden, filter, rules }))
    }

    fn read_rows<R: std::io::BufRead>(
        &self,
        mut rows: RowStream<R>,
        input: &mut SheetInput,
        settings: &mut RowSettings,
        watch: &Watch,
        done: f32,
    ) -> Result<()> {
        let mut shared = Shared::default();
        // 結果が広がる数式と、その範囲。
        let mut arrays: Vec<(usize, Area)> = Vec::new();
        while let Some(row) = rows.next()? {
            if row.number.is_multiple_of(8192) {
                watch.step(done)?;
            }
            arrays.retain(|(_, area)| area.last.row >= row.number);
            if row.hidden || row.height == Some(0.) {
                settings.hidden.insert(row.number);
            }
            if let Some(height) = row.height.map(height_px).filter(|height| *height > 0.) {
                settings.sizes.load_row(row.number, height, row.custom_height);
            }
            let row_look = row.style.map(|style| self.styles.look(style));
            if let Some(look) = &row_look {
                settings.rows.insert(row.number, look.clone());
            }
            for cell in row.cells {
                let look = self.styles.look(cell.style);
                let inherited = row_look
                    .as_ref()
                    .or_else(|| settings.columns.get(&cell.at.column))
                    .unwrap_or(&settings.usual);
                if !Arc::ptr_eq(&look, inherited) && look != *inherited {
                    settings.cells.insert(cell.at, look);
                }
                let format = self.styles.format(cell.style).cloned();
                let value = cell.literal(self.strings)?;
                let formula = cell.formula.as_ref();
                let text =
                    formula.and_then(|formula| Some((shared.text(cell.at, formula)?, formula)));
                if let Some((text, formula)) = text {
                    let array = formula.kind == "array";
                    let area = formula.reference.as_deref().and_then(Area::parse);
                    if let Some(area) = area.filter(|area| array && area.first != area.last) {
                        arrays.push((input.formulas.len(), area));
                    }
                    input.formulas.push(FormulaInput {
                        at: cell.at,
                        text: from_file(&text, self.tables, self.index, cell.at),
                        value,
                        array,
                        // 動的配列には、セルに印（cm）が付いている。
                        fixed: area.filter(|_| array && !cell.attributes.contains(" cm=")),
                        spread: Vec::new(),
                    });
                } else if value != Value::Empty {
                    if let Some((index, _)) = arrays.iter().find(|(_, area)| area.contains(cell.at))
                    {
                        input.formulas[*index].spread.push((cell.at, value));
                    } else {
                        let content = value.into();
                        input.cells.push((cell.at, Cell { content, format }));
                        continue;
                    }
                }
                if format.is_some() {
                    input.cells.push((cell.at, Cell { format, ..Cell::default() }));
                }
            }
        }
        Ok(())
    }
}
