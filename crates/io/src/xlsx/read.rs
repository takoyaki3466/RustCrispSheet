//! xlsx を開いて、ブックを作る。

use std::collections::HashMap;

use quick_xml::Reader;
use quick_xml::events::Event;
use table_editor_core::load::{FormulaInput, Name, SheetInput, Target};
use table_editor_core::refs::{rewrite, translate};
use table_editor_core::{Area, Axis, Book, Cell, ColumnKind, Pos, Value};

use super::cells::{Rows, read_strings, unescape_control};
use super::formula::{Table, from_file};
use super::package::{Bytes, Package};
use super::styles::Styles;
use super::xml::{Element, attribute};
use crate::error::{Error, Result, Watch};

/// 元のファイルと、その中のシートの場所。保存のときの下敷きにする。
#[derive(Clone, Debug)]
pub struct Template {
    pub(super) bytes: Bytes,
    pub(super) workbook: String,
    /// ブックのシートの順に並ぶ。
    pub(super) sheets: Vec<SheetPart>,
    pub(super) tables: Vec<TablePart>,
    /// ブックの内容が、すべて `bytes` にあるか。
    pub(super) complete: bool,
}

#[derive(Clone, Debug)]
pub(super) struct SheetPart {
    pub part: String,
}

#[derive(Clone, Debug)]
pub(super) struct TablePart {
    pub part: String,
    pub table: Table,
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

    let mut tables = Vec::new();
    for (index, sheet) in sheets.iter().enumerate() {
        for relation in package.relations(&sheet.part)? {
            if let (true, Some(part)) = (relation.kind == "table", relation.target) {
                let table = read_table(&package.document(&part)?.root, index, &names[index]);
                tables.extend(table.map(|table| TablePart { part, table }));
            }
        }
    }
    let known: Vec<Table> = tables.iter().map(|part| part.table.clone()).collect();

    let strings = match part_of("sharedStrings").filter(|part| package.has(part)) {
        Some(part) => read_strings(package.stream(&part)?)?,
        None => Vec::new(),
    };
    watch.step(0.15)?;
    let styles = match part_of("styles").filter(|part| package.has(part)) {
        Some(part) => Styles::read(Some(&package.read(&part)?))?,
        None => Styles::read(None)?,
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
        book_names.push(Name { name, scope, target });
    }

    let mut inputs = Vec::new();
    let share = 0.6 / sheets.len() as f32;
    for (index, sheet) in sheets.iter().enumerate() {
        let done = 0.15 + share * index as f32;
        let source = SheetSource { index, strings: &strings, styles: &styles, tables: &known };
        let mut input = source.read(&mut package, &sheet.part, watch, done)?;
        input.name.clone_from(&names[index]);
        inputs.push(input);
        watch.step(done + share)?;
    }
    drop(strings);
    let book = Book::load(inputs, book_names)?;
    let kept: usize = (0..sheets.len()).map(|sheet| book.kept(sheet).count()).sum();
    if kept > 0 {
        notes.push(format!(
            "計算できない数式が{kept}個あります。ファイルに残っていた結果を見せ、数式もそのまま残します"
        ));
    }
    watch.step(1.)?;
    let template = Template { bytes, workbook, sheets, tables, complete: true };
    Ok(Opened { book, template, notes })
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

pub(super) fn read_table(root: &Element, sheet: usize, sheet_name: &str) -> Option<Table> {
    let count = |name: &str, usual: u32| {
        root.attr(name).and_then(|count| count.parse().ok()).unwrap_or(usual)
    };
    let columns = root.child("tableColumns")?.elements();
    Some(Table {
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

struct SheetSource<'a> {
    index: usize,
    strings: &'a [String],
    styles: &'a Styles,
    tables: &'a [Table],
}

impl SheetSource<'_> {
    fn read(
        &self,
        package: &mut Package,
        part: &str,
        watch: &Watch,
        done: f32,
    ) -> Result<SheetInput> {
        let mut reader = Reader::from_reader(package.stream(part)?);
        let mut buffer = Vec::new();
        let mut input = SheetInput::default();
        let mut has_kind = vec![false; Axis::Columns.limit() as usize + 1];
        loop {
            buffer.clear();
            match reader.read_event_into(&mut buffer)? {
                Event::Start(start) if start.local_name().as_ref() == "sheetData" => {
                    let rows = Rows::new(&mut reader, false);
                    self.read_rows(rows, &mut input, watch, done)?;
                    return Ok(input);
                }
                Event::Empty(start) if start.local_name().as_ref() == "sheetData" => {
                    return Ok(input);
                }
                Event::Empty(start) if start.local_name().as_ref() == "col" => {
                    let number = |name| attribute(&start, name).and_then(|n| n.parse::<u32>().ok());
                    let format = number("style").and_then(|style| self.styles.format(style));
                    if let (Some(first), Some(last), Some("@")) =
                        (number("min"), number("max"), format.map(AsRef::as_ref))
                    {
                        // 同じ列を何度も挙げるファイルで、際限なく増えないようにする。
                        for column in first.max(1)..=last.min(Axis::Columns.limit()) {
                            if !std::mem::replace(&mut has_kind[column as usize], true) {
                                input.kinds.push((column, ColumnKind::Text));
                            }
                        }
                    }
                }
                Event::Eof => return Err(Error::Damaged(format!("{part} に表がありません"))),
                _ => {}
            }
        }
    }

    fn read_rows<R: std::io::BufRead>(
        &self,
        mut rows: Rows<R>,
        input: &mut SheetInput,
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
            for cell in row.cells {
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
