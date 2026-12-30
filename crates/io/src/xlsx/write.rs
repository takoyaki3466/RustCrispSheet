//! ブックを xlsx に書く。元のファイルを下敷きにして、変わった所だけを書き直す。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, Read, Seek, Write};
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, sync_channel};

use quick_xml::Reader;
use quick_xml::events::Event;
use rust_crisp_sheet_core::book::canonical;
use rust_crisp_sheet_core::chart::Chart;
use rust_crisp_sheet_core::figure::Body;
use rust_crisp_sheet_core::filter::Filter;
use rust_crisp_sheet_core::format::plain;
use rust_crisp_sheet_core::load::needs_array;
use rust_crisp_sheet_core::pivot::Pivot;
use rust_crisp_sheet_core::style::CellStyle;
use rust_crisp_sheet_core::table::Table;
use rust_crisp_sheet_core::{
    Area, Axis, Book, ChartId, Content, ErrorKind, Layout, Pos, Used, Value, address::column_name,
};
use zip::ZipWriter;

use super::adjust::{Adjust, insert_after};
use super::blocks::{Feed, RowStream};
use super::cells::{RawCell, RawRow, escape_text, push_text, read_strings};
use super::chart::{
    Context, DRAWING, Grid, SHEET_DRAWING, change_chart, new_anchor, new_chart, next_id, normal,
    read_anchor, read_chart, same_place, write_anchor,
};
use super::figure::{change_figure, new_figure, picture_type, read_figure};
use super::formula::{TableRef, from_file, mentions_table, to_file};
use super::note;
use super::package::{Changes, Package, options, relations_name, relations_of};
use super::print;
use super::read::{Shared, SheetPart, TablePart, Template};
use super::sheet::{
    ColumnStyles, Writer, column_styles, height_points, height_px, on_table, place, read_filter,
};
use super::styles::Styles;
use super::xml::{Document, Element, Node, raw};
use crate::error::{Error, Result, Watch};

const RELATION: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const SHEET_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const METADATA_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml";
const STYLES_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml";
const DRAWING_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
const TABLE_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml";
const CHART_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
/// 足した部品の名前と、その種類。
type Added = (String, &'static str);

/// 読むマクロの大きさの上限。
const MAX_MACROS: u64 = 64 << 20;
/// Excel のセルに入る文字の数（UTF-16 で数える）。
const MAX_TEXT: usize = 32_767;
const MAX_FORMULA: usize = 8_192;

fn blank_sheet() -> String {
    format!("{HEAD}<worksheet xmlns=\"{MAIN}\" xmlns:r=\"{RELATION}\"><sheetData/></worksheet>")
}

/// 書式のないファイルに足す、最小の書式。
fn default_styles() -> String {
    format!(
        "{HEAD}<styleSheet xmlns=\"{MAIN}\"><fonts count=\"1\"><font><sz val=\"11\"/>\
                 <name val=\"游ゴシック\"/><family val=\"3\"/><charset val=\"128\"/></font></fonts>\
                 <fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill>\
                 <patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border>\
                 <left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\">\
                 <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
                 <cellXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" \
                 xfId=\"0\"/></cellXfs><cellStyles count=\"1\"><cellStyle name=\"標準\" xfId=\"0\" \
                 builtinId=\"0\"/></cellStyles></styleSheet>"
    )
}

impl Template {
    /// 元のファイルがないブックのための、空の下敷き。
    pub fn blank(names: &[String]) -> Result<Self> {
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let mut add = |name: &str, text: &str| -> Result<()> {
            zip.start_file(name, options())?;
            zip.write_all(text.as_bytes())?;
            Ok(())
        };
        let mut types = String::new();
        let mut list = String::new();
        let mut relations = String::new();
        let mut sheets = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let number = index + 1;
            let part = format!("xl/worksheets/sheet{number}.xml");
            types += &format!("<Override PartName=\"/{part}\" ContentType=\"{SHEET_TYPE}\"/>");
            list += &format!(
                "<sheet name=\"{}\" sheetId=\"{number}\" r:id=\"rId{number}\"/>",
                super::xml::escape(name)
            );
            relations += &format!(
                "<Relationship Id=\"rId{number}\" Type=\"{RELATION}/worksheet\" \
                 Target=\"worksheets/sheet{number}.xml\"/>"
            );
            add(&part, &blank_sheet())?;
            sheets.push(SheetPart { part });
        }
        let kind = "application/vnd.openxmlformats-officedocument.spreadsheetml";
        let package = "http://schemas.openxmlformats.org/package/2006";
        add(
            "[Content_Types].xml",
            &format!(
                "{HEAD}<Types xmlns=\"{package}/content-types\"><Default Extension=\"rels\" \
                 ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
                 <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
                 <Override PartName=\"/xl/workbook.xml\" ContentType=\"{kind}.sheet.main+xml\"/>\
                 <Override PartName=\"/xl/styles.xml\" ContentType=\"{kind}.styles+xml\"/>\
                 {types}</Types>"
            ),
        )?;
        add(
            "_rels/.rels",
            &format!(
                "{HEAD}<Relationships xmlns=\"{package}/relationships\"><Relationship Id=\"rId1\" \
                 Type=\"{RELATION}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
            ),
        )?;
        add(
            "xl/workbook.xml",
            &format!(
                "{HEAD}<workbook xmlns=\"{MAIN}\" xmlns:r=\"{RELATION}\"><bookViews>\
                 <workbookView/></bookViews><sheets>{list}</sheets></workbook>"
            ),
        )?;
        add(
            "xl/_rels/workbook.xml.rels",
            &format!(
                "{HEAD}<Relationships xmlns=\"{package}/relationships\">{relations}\
                 <Relationship Id=\"rId{}\" Type=\"{RELATION}/styles\" Target=\"styles.xml\"/>\
                 </Relationships>",
                names.len() + 1
            ),
        )?;
        add("xl/styles.xml", &default_styles())?;
        let bytes = zip.finish()?.into_inner().into();
        let workbook = "xl/workbook.xml".to_owned();
        Ok(Self {
            bytes,
            workbook,
            sheets,
            tables: Vec::new(),
            charts: Vec::new(),
            figures: Vec::new(),
            pivots: Vec::new(),
            complete: false,
        })
    }

    /// 保存すると失われるもの。
    pub fn losses(&self) -> Result<Vec<String>> {
        let mut package = Package::open(self.bytes.clone())?;
        let signed = package.relations("")?.iter().any(|relation| relation.kind == "origin");
        Ok(if signed { vec!["デジタル署名".to_owned()] } else { Vec::new() })
    }

    /// Excel の決まりで書けないため、保存すると失われるもの。
    pub fn unwritable(&self, book: &Book) -> Vec<String> {
        let tables = book.table_refs();
        let any = |test: &dyn Fn(usize) -> bool| (0..book.sheet_names().count()).any(test);
        let merged =
            |sheet| book.merges(sheet).all().iter().any(|area| on_table(&tables, sheet, *area));
        let filtered = |sheet| {
            let own = |area| book.tables(sheet).iter().any(|t| t.filter_area() == area);
            let filter = book.filter(sheet).map(Filter::area).filter(|area| !own(*area));
            filter.is_some_and(|area| on_table(&tables, sheet, area))
        };
        [
            (any(&merged), "テーブルの中で結合したセル（結合だけを解除します）"),
            (any(&filtered), "テーブルと重なるフィルター"),
        ]
        .into_iter()
        .filter(|(lost, _)| *lost)
        .map(|(_, name)| name.to_owned())
        .collect()
    }

    /// マクロを含むか。含むファイルは `.xlsm` でしか保存できない。
    pub fn has_macros(&self) -> Result<bool> {
        let mut package = Package::open(self.bytes.clone())?;
        let relations = package.relations(&self.workbook)?;
        Ok(relations.iter().any(|relation| relation.kind == "vbaProject"))
    }

    /// マクロの入れ物（`vbaProject.bin`）の中身。なければ `None`。
    pub fn macros(&self) -> Result<Option<Vec<u8>>> {
        let mut package = Package::open(self.bytes.clone())?;
        let relations = package.relations(&self.workbook)?;
        let mut found = relations.into_iter().filter(|relation| relation.kind == "vbaProject");
        let Some(part) = found.find_map(|relation| relation.target) else { return Ok(None) };
        let mut bytes = Vec::new();
        package.stream(&part)?.take(MAX_MACROS + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_MACROS {
            return Err(Error::TooBig("マクロは 64 MB まで"));
        }
        Ok(Some(bytes))
    }
}

/// テーブルの直し方の結果。
#[derive(Default)]
struct TableChanges {
    /// 直した後のテーブル。シートは、ブックでの初めの番号。名前は元のまま。
    tables: Vec<TableRef>,
    renames: Vec<(String, String, String)>,
    /// 名前の変わったテーブル。
    names: Vec<(String, String)>,
    /// 今のテーブル。新しいものを含む。シートは今の番号。
    now: Vec<TableRef>,
    /// 見出しとして書かなければならない文字。シートは今の番号。
    headers: HashMap<(usize, Pos), String>,
    dropped: HashSet<String>,
}

struct Saver<'a> {
    /// Excel の文字の数の上限を守るか。
    strict: bool,
    book: &'a Book,
    template: &'a Template,
    layout: Layout,
    strings: Vec<String>,
    used_strings: RefCell<Vec<bool>>,
    styles: RefCell<Styles>,
    old_tables: Vec<TableRef>,
    tables: TableChanges,
    /// 新しいテーブルの、シートとのつながりの番号。
    new_tables: BTreeMap<usize, Vec<String>>,
    names: Vec<String>,
    /// 図を新しく付けたシート（今の番号）と、そのつながりの番号。
    drawings: BTreeMap<usize, String>,
    /// メモの枠を新しく付けたシートと、つながりの番号。
    legacy_drawings: BTreeMap<usize, String>,
    /// 動的配列の印の番号。使ったときに、部品を足す。
    dynamic: DynamicMark,
}

struct DynamicMark {
    number: Option<u32>,
    used: std::cell::Cell<bool>,
}

pub fn save<W: Write + Seek + Send>(
    book: &Book,
    template: &Template,
    out: W,
    watch: &Watch,
) -> Result<W> {
    write(book, template, out, watch, true)
}

/// 控えを書く。自分で読めればよいので、Excel の文字の数の上限を超えていても書く。
pub fn save_backup<W: Write + Seek + Send>(
    book: &Book,
    template: &Template,
    out: W,
    watch: &Watch,
) -> Result<W> {
    write(book, template, out, watch, false)
}

fn write<W: Write + Seek + Send>(
    book: &Book,
    template: &Template,
    out: W,
    watch: &Watch,
    strict: bool,
) -> Result<W> {
    let mut out = out;
    if template.complete && book.is_untouched() {
        out.write_all(&template.bytes)?;
        return Ok(out);
    }
    let mut package = Package::open(template.bytes.clone())?;
    let layout = book.layout();
    let workbook_relations = package.relations(&template.workbook)?;
    let part_of = |package: &Package, kind: &str| {
        let relation = workbook_relations.iter().find(|relation| relation.kind == kind);
        relation.and_then(|r| r.target.clone()).filter(|part| package.has(part))
    };
    let strings_part = part_of(&package, "sharedStrings");
    let strings = match &strings_part {
        Some(part) => read_strings(package.stream(part)?)?,
        None => Vec::new(),
    };
    let theme = match part_of(&package, "theme") {
        Some(part) => package.read(&part).ok(),
        None => None,
    };
    let styles_part = part_of(&package, "styles");
    let styles = match &styles_part {
        Some(part) => Styles::read(Some(&package.read(part)?), theme.as_deref())?,
        None => Styles::read(Some(&default_styles()), theme.as_deref())?,
    };
    let metadata_part = part_of(&package, "sheetMetadata");
    let metadata = match &metadata_part {
        Some(part) => find_dynamic(&package.document(part)?.root),
        None => Some(1),
    };
    let mut changes = Changes::new();
    let tables = change_tables(book, template, &layout, &mut package, &mut changes)?;
    watch.step(0.1)?;

    let mut saver = Saver {
        names: book.sheet_names().map(str::to_owned).collect(),
        new_tables: BTreeMap::new(),
        drawings: BTreeMap::new(),
        legacy_drawings: BTreeMap::new(),
        strict,
        book,
        template,
        used_strings: RefCell::new(vec![false; strings.len()]),
        strings,
        styles: RefCell::new(styles),
        old_tables: template.tables.iter().map(|part| part.table.clone()).collect(),
        tables,
        layout,
        dynamic: DynamicMark { number: metadata, used: false.into() },
    };
    let (parts, mut added) = saver.change_workbook(&mut package, &mut changes)?;
    if !saver.adjust_is_noop() {
        saver.change_parts(&mut package, &mut changes)?;
    }
    saver.new_tables = saver.finish_tables(&mut package, &mut changes, &parts, &mut added)?;
    saver.drawings = saver.change_charts(&mut package, &mut changes, &parts, &mut added)?;
    saver.legacy_drawings = saver.change_notes(&mut package, &mut changes, &parts, &mut added)?;
    saver.change_pivots(&mut package, &mut changes, &parts, &mut added)?;
    changes.drop_unreachable(&mut package)?;
    changes.forget_unchanged(&mut package)?;

    let mut zip = ZipWriter::new(out);
    let share = 0.7 / parts.len() as f32;
    for (now, part) in parts.iter().enumerate() {
        zip.start_file(part.as_str(), options())?;
        let done = 0.15 + share * now as f32;
        zip = squeeze(zip, |out| {
            if saver.layout.first(now).is_some() {
                saver.write_sheet(now, package.stream(part)?, out, watch, done)
            } else {
                saver.write_sheet(now, blank_sheet().as_bytes(), out, watch, done)
            }
        })?;
        changes.dropped.insert(part.to_lowercase());
        watch.step(done + share)?;
    }
    if saver.dynamic.used.get() && metadata_part.is_none() {
        let part = ("metadata", "sheetMetadata", METADATA_TYPE);
        add_part(template, &mut package, &mut changes, &mut added, part, default_metadata())?;
    }
    let Saver { styles, used_strings, .. } = saver;
    if let Some(text) = styles.into_inner().finish() {
        match styles_part {
            Some(part) => drop(changes.parts.insert(part, text)),
            None => {
                let part = ("styles", "styles", STYLES_TYPE);
                add_part(template, &mut package, &mut changes, &mut added, part, text)?;
            }
        }
    }
    // 種類の一覧は、書いたシートを外す前の状態から作る。
    let written: Vec<String> = parts.iter().map(|part| part.to_lowercase()).collect();
    changes.dropped.retain(|part| !written.contains(part));
    changes.content_types(&mut package, &added)?;
    changes.dropped.extend(written);

    let used = used_strings.into_inner();
    // 消した文字を、ファイルに残さない。ほかの種類のシートがあれば、そこで使うかもしれない。
    let only_sheets = workbook_relations
        .iter()
        .all(|r| !matches!(r.kind.as_str(), "dialogsheet" | "xlMacrosheet" | "xlIntlMacrosheet"));
    if let Some(part) = strings_part.filter(|_| only_sheets && used.contains(&false)) {
        zip.start_file(part.as_str(), options())?;
        blank_strings(package.stream(&part)?, &used, &mut zip)?;
        changes.dropped.insert(part.to_lowercase());
    }
    for (name, text) in &changes.parts {
        if !changes.dropped.contains(&name.to_lowercase()) {
            zip.start_file(name.as_str(), options())?;
            zip.write_all(text.as_bytes())?;
        }
    }
    for (name, bytes) in &changes.pictures {
        let stored =
            options().compression_method(zip::CompressionMethod::Stored).compression_level(None);
        zip.start_file(name.as_str(), stored)?;
        zip.write_all(bytes)?;
    }
    let names: Vec<String> = package.names().map(str::to_owned).collect();
    for name in names {
        let key = name.to_lowercase();
        let changed = changes.parts.keys().any(|part| part.to_lowercase() == key);
        if !changed && !changes.dropped.contains(&key) {
            package.copy_to(&name, &mut zip)?;
        }
    }
    let out = zip.finish()?;
    watch.step(1.)?;
    Ok(out)
}

/// 使わなくなった文字を空にする。番号がずれないように、場所は残す。
fn blank_strings<R: BufRead>(input: R, used: &[bool], out: &mut impl Write) -> Result<()> {
    let mut reader = Reader::from_reader(input);
    let mut buffer = Vec::new();
    let mut index = 0;
    let mut text = String::new();
    loop {
        buffer.clear();
        match reader.read_event_into(&mut buffer)? {
            Event::Start(start) if start.local_name().as_ref() == "si" => {
                let start = start.to_owned();
                let mut item = Element::read(&mut reader, &start)?;
                if used.get(index) == Some(&false) {
                    let name = item.sibling_name("t");
                    item = Element::new(item.name());
                    item.children.push(Node::Element(Element::new(&name)));
                }
                index += 1;
                item.write(&mut text);
            }
            Event::Start(start) => {
                text += &format!("<{}{}>", start.name().as_ref(), start.attributes_raw());
            }
            Event::Empty(start) => {
                index += usize::from(start.local_name().as_ref() == "si");
                text += &format!("<{}{}/>", start.name().as_ref(), start.attributes_raw());
            }
            Event::End(end) => text += &format!("</{}>", end.name().as_ref()),
            Event::Eof => break,
            other => text.extend(raw(&other)),
        }
        if text.len() > 1 << 16 {
            out.write_all(text.as_bytes())?;
            text.clear();
        }
    }
    out.write_all(text.as_bytes())?;
    Ok(())
}

/// 動的配列の印が、`cm` の何番目か。印がなければ `None`。
fn find_dynamic(root: &Element) -> Option<u32> {
    let kinds = root.child("metadataTypes")?.elements();
    let kind = kinds.into_iter().position(|kind| kind.attr("name").as_deref() == Some("XLDAPR"))?;
    let wanted = (kind + 1).to_string();
    let marks = root.child("cellMetadata")?.elements();
    let found = marks.into_iter().position(|mark| {
        mark.elements().count() == 1
            && mark.child("rc").and_then(|rc| rc.attr("t")).as_deref() == Some(&wanted)
    })?;
    Some(found as u32 + 1)
}

fn new_name(package: &Package, changes: &Changes, folder: &str, stem: &str) -> String {
    new_name_of(package, changes, folder, stem, "xml")
}

fn new_name_of(
    package: &Package,
    changes: &Changes,
    folder: &str,
    stem: &str,
    kind: &str,
) -> String {
    (1..)
        .map(|number| format!("{folder}{stem}{number}.{kind}"))
        .find(|name| {
            !package.has(name)
                && !changes.parts.contains_key(name)
                && !changes.pictures.contains_key(name)
        })
        .unwrap_or_default()
}

/// つながりのない部品の、つながりの一覧。
fn no_relations() -> String {
    let package = "http://schemas.openxmlformats.org/package/2006/relationships";
    format!("{HEAD}<Relationships xmlns=\"{package}\"/>")
}

/// つながりを足し、その番号を返す。
fn add_relation(document: &mut Document, kind: &str, part: &str) -> String {
    let taken: HashSet<String> =
        document.root.elements().filter_map(|element| element.attr("Id")).collect();
    let id = (1..)
        .map(|number| format!("rId{number}"))
        .find(|id| !taken.contains(id))
        .unwrap_or_default();
    let relation = Element::new(&document.root.sibling_name("Relationship"))
        .with("Id", &id)
        .with("Type", &format!("{RELATION}/{kind}"))
        .with("Target", &format!("/{part}"));
    document.root.children.push(Node::Element(relation));
    id
}

/// 元の表の写しをブックの一覧に足し、その番号を返す。
fn add_pivot_cache(root: &mut Element, relation: &str) -> u32 {
    // 拡張の一覧にも、同じ種類の番号がある。
    fn last(element: &Element) -> u32 {
        let own = element.attr("cacheId").and_then(|id| id.parse().ok()).unwrap_or(0);
        element.elements().map(last).fold(own, u32::max)
    }
    let id = last(root) + 1;
    if root.child("pivotCaches").is_none() {
        let element = Element::new(&root.sibling_name("pivotCaches"));
        let before = [
            "sheets",
            "functionGroups",
            "externalReferences",
            "definedNames",
            "calcPr",
            "oleSize",
            "customWorkbookViews",
        ];
        insert_after(root, element, &before);
    }
    if let Some(caches) = root.child_mut("pivotCaches") {
        let element = Element::new(&caches.sibling_name("pivotCache"))
            .with("cacheId", &id.to_string())
            .with("xmlns:r", RELATION)
            .with("r:id", relation);
        caches.children.push(Node::Element(element));
    }
    id
}

/// ブックの部品を1つ足す。`part` は、名前の初め・つながりの種類・中身の種類。
fn add_part(
    template: &Template,
    package: &mut Package,
    changes: &mut Changes,
    added: &mut Vec<Added>,
    (stem, kind, content): (&str, &str, &'static str),
    text: String,
) -> Result<()> {
    let folder = template.workbook.rsplit_once('/').map_or("", |(folder, _)| folder);
    let folder = if folder.is_empty() { String::new() } else { format!("{folder}/") };
    let part = new_name(package, changes, &folder, stem);
    let name = relations_name(&template.workbook);
    let relations = changes.read(package, &name)?.unwrap_or_default();
    let mut relations = Document::parse(&relations)?;
    add_relation(&mut relations, kind, &part);
    changes.parts.insert(name, relations.write());
    changes.parts.insert(part.clone(), text);
    added.push((part, content));
    Ok(())
}

/// 動的配列の印を1つだけ持つ部品。
fn default_metadata() -> String {
    let array = "http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray";
    format!(
        "{HEAD}<metadata xmlns=\"{MAIN}\" xmlns:xda=\"{array}\"><metadataTypes count=\"1\">\
         <metadataType name=\"XLDAPR\" minSupportedVersion=\"120000\" copy=\"1\" pasteAll=\"1\" \
         pasteValues=\"1\" merge=\"1\" splitFirst=\"1\" rowColShift=\"1\" clearFormats=\"1\" \
         clearComments=\"1\" assign=\"1\" coerce=\"1\" cellMeta=\"1\"/></metadataTypes>\
         <futureMetadata name=\"XLDAPR\" count=\"1\"><bk><extLst>\
         <ext uri=\"{{bdbb8cdc-fa1e-496e-a857-3c3f30c029c3}}\"><xda:dynamicArrayProperties \
         fDynamic=\"1\" fCollapsed=\"0\"/></ext></extLst></bk></futureMetadata>\
         <cellMetadata count=\"1\"><bk><rc t=\"1\" v=\"0\"/></bk></cellMetadata></metadata>"
    )
}

/// テーブルの範囲と列を、今の行・列に合わせる。
fn change_tables(
    book: &Book,
    template: &Template,
    layout: &Layout,
    package: &mut Package,
    changes: &mut Changes,
) -> Result<TableChanges> {
    let mut found = TableChanges::default();
    for part in &template.tables {
        let old = &part.table;
        let Some(now) = layout.now(old.sheet) else { continue };
        let mut document = package.document(&part.part)?;
        let shown = book.tables(now).iter().find(|t| t.origin.as_ref() == Some(&part.part));
        // ただの表に戻したか、行や列を消してなくなったテーブル。
        let Some(shown) = shown else {
            found.dropped.insert(part.part.to_lowercase());
            continue;
        };
        let area = shown.area;
        if shown.name != old.name {
            found.names.push((old.name.clone(), shown.name.clone()));
        }
        let new_name = shown.name.clone();
        let mut table = TableRef {
            area,
            header: shown.header,
            totals: shown.totals,
            sheet_name: layout.name(old.sheet).unwrap_or_default().to_owned(),
            ..old.clone()
        };
        let mut before: HashMap<u32, usize> = HashMap::new();
        for index in 0..old.columns.len() {
            let column = old.area.first.column + index as u32;
            if let Some([column, _]) = layout.span(old.sheet, Axis::Columns, [column, column]) {
                before.insert(column, index);
            }
        }
        table.columns.clear();
        let mut taken = HashSet::new();
        for column in area.first.column..=area.last.column {
            let index = before.get(&column);
            let at = Pos::new(area.first.row, column);
            let shown = match book.value(now, at) {
                Value::Text(text) => text,
                value => {
                    let format = book.cell(now, at).format;
                    rust_crisp_sheet_core::format::display(&value, format.as_deref())
                }
            };
            let was = index.map(|index| old.columns[*index].clone());
            let wanted = if table.header { shown.clone() } else { was.clone().unwrap_or_default() };
            let mut name = if wanted.is_empty() { was.unwrap_or_default() } else { wanted };
            if name.is_empty() || taken.contains(&name.to_lowercase()) {
                let stem = if name.is_empty() { "列".to_owned() } else { name };
                name = (1..)
                    .map(|number| format!("{stem}{number}"))
                    .find(|name| {
                        !taken.contains(&name.to_lowercase())
                            && !old.columns.iter().any(|c| c.eq_ignore_ascii_case(name))
                    })
                    .unwrap_or_default();
            }
            taken.insert(name.to_lowercase());
            // 見出しは、列の名前と同じ文字でなければならない。
            if table.header
                && !matches!(book.cell(now, at).content, Content::Text(text) if text == name)
            {
                found.headers.insert((now, at), name.clone());
            }
            if let Some(index) = index.filter(|index| old.columns[**index] != name) {
                found.renames.push((old.name.clone(), old.columns[*index].clone(), name.clone()));
            }
            table.columns.push(name);
        }
        change_columns(book, now, &mut document.root, old, &table, &before);
        found.now.push(TableRef { name: new_name, sheet: now, ..table.clone() });
        found.tables.push(table);
        changes.parts.insert(part.part.clone(), document.write());
    }
    // 数式は、すべてのテーブルの列の名前が決まった後で直す。
    let olds: Vec<TableRef> = template.tables.iter().map(|part| part.table.clone()).collect();
    for part in &template.tables {
        let Some(text) = changes.parts.get(&part.part) else { continue };
        let mut document = Document::parse(text)?;
        let adjust = Adjust {
            layout,
            renames: &found.renames,
            tables: &found.tables,
            old_tables: &olds,
            names: &found.names,
        };
        // 範囲は `change_columns` で直してある。
        let area = document.root.attr("ref");
        for child in document.root.elements_mut() {
            adjust.element(child, part.table.sheet);
        }
        document.root.set_attr("ref", area.as_deref());
        changes.parts.insert(part.part.clone(), document.write());
    }
    // 新しいテーブル。
    let made = book.table_refs().into_iter().filter(|table| {
        let known = |now: &TableRef| now.name == table.name && now.sheet == table.sheet;
        !found.now.iter().any(known)
    });
    for table in made.collect::<Vec<_>>() {
        let places = (table.area.first.column..).map(|c| Pos::new(table.area.first.row, c));
        for (name, at) in table.columns.iter().zip(places).filter(|_| table.header) {
            if !matches!(book.cell(table.sheet, at).content, Content::Text(text) if text == *name) {
                found.headers.insert((table.sheet, at), name.clone());
            }
        }
        found.now.push(table);
    }
    // なくなったテーブルへのつながりを、シートから外す。
    for sheet in &template.sheets {
        let gone: Vec<String> = package
            .relations(&sheet.part)?
            .into_iter()
            .filter(|r| {
                r.target.as_ref().is_some_and(|t| found.dropped.contains(&t.to_lowercase()))
            })
            .map(|relation| relation.id)
            .collect();
        if !gone.is_empty() {
            let name = relations_name(&sheet.part);
            let mut document = package.document(&name)?;
            document.root.retain(|r| r.attr("Id").is_none_or(|id| !gone.contains(&id)));
            changes.parts.insert(name, document.write());
        }
    }
    Ok(found)
}

/// 列の名前の中の改行を、テーブルの部品での書き方にする。
fn escape_title(title: &str) -> String {
    title.replace('\r', "_x000d_").replace('\n', "_x000a_")
}

fn change_columns(
    book: &Book,
    now: usize,
    root: &mut Element,
    old: &TableRef,
    table: &TableRef,
    before: &HashMap<u32, usize>,
) {
    root.set_attr("ref", Some(&table.area.to_string()));
    if old.totals && !table.totals {
        root.set_attr("totalsRowCount", None);
    }
    let Some(list) = root.child_mut("tableColumns") else { return };
    let olds: Vec<Element> = list.elements().cloned().collect();
    let next = olds.iter().filter_map(|column| column.attr("id")?.parse::<u32>().ok()).max();
    let mut next = next.unwrap_or(0);
    let name = list.sibling_name("tableColumn");
    list.children.clear();
    for (offset, title) in table.columns.iter().enumerate() {
        let column = table.area.first.column + offset as u32;
        let mut element = match before.get(&column).and_then(|index| olds.get(*index)) {
            Some(element) => element.clone(),
            None => {
                next += 1;
                Element::new(&name).with("id", &next.to_string())
            }
        };
        let title = escape_title(title);
        if element.attr("name").as_deref() != Some(&title) {
            element.set_attr("name", Some(&title));
        }
        if old.totals && !table.totals {
            // 集計の行だけを消したら、集計の設定も消す。
            element.set_attr("totalsRowLabel", None);
            element.set_attr("totalsRowFunction", None);
            element.retain(|child| child.local() != "totalsRowFormula");
        }
        if table.totals {
            // 集計の行を書き換えていたら、テーブルの側の設定も合わせる。
            let cell = book.cell(now, Pos::new(table.area.last.row, column)).content;
            if element.attr("totalsRowLabel").is_some() {
                let label = match &cell {
                    Content::Text(text) => Some(text.as_str()),
                    _ => None,
                };
                element.set_attr("totalsRowLabel", label);
            }
            let is_formula = matches!(cell, Content::Formula(_) | Content::Kept(_));
            if element.attr("totalsRowFunction").is_some() && !is_formula {
                element.set_attr("totalsRowFunction", None);
                element.retain(|child| child.local() != "totalsRowFormula");
            }
        }
        list.children.push(Node::Element(element));
    }
    let count = table.columns.len().to_string();
    list.set_attr("count", Some(&count));
}

impl Saver<'_> {
    fn adjust(&self) -> Adjust<'_> {
        Adjust {
            layout: &self.layout,
            renames: &self.tables.renames,
            tables: &self.tables.tables,
            old_tables: &self.old_tables,
            names: &self.tables.names,
        }
    }

    /// テーブルの見た目・集計・絞り込みを今の内容に合わせ、新しいテーブルの部品を作る。
    /// 新しいテーブルの、シートごとのつながりの番号を返す。
    fn finish_tables(
        &self,
        package: &mut Package,
        changes: &mut Changes,
        parts: &[String],
        added: &mut Vec<Added>,
    ) -> Result<BTreeMap<usize, Vec<String>>> {
        let folder = self.template.workbook.rsplit_once('/');
        let folder = folder.map_or(String::new(), |(folder, _)| format!("{folder}/"));
        let mut last = 0;
        let mut made = Vec::new();
        for table in &self.tables.now {
            let shown = self.book.tables(table.sheet).iter().find(|t| t.name == table.name);
            let Some(shown) = shown else { continue };
            let known = self
                .template
                .tables
                .iter()
                .find(|part| Some(&part.part) == shown.origin.as_ref())
                .filter(|part| changes.parts.contains_key(&part.part));
            let Some(known) = known else {
                made.push((table, shown));
                continue;
            };
            let text = changes.parts.get(&known.part).map_or("", String::as_str);
            let mut document = Document::parse(text)?;
            let id = document.root.attr("id").and_then(|id| id.parse().ok()).unwrap_or(0);
            last = last.max(id);
            self.finish_table(&mut document.root, table, shown, Some(known));
            changes.parts.insert(known.part.clone(), document.write());
        }
        let mut ids: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for (table, shown) in made {
            last += 1;
            let part = new_name(package, changes, &format!("{folder}tables/"), "table");
            let mut root = Element::new("table").with("xmlns", MAIN).with("id", &last.to_string());
            root.set_attr("ref", Some(&table.area.to_string()));
            let mut columns =
                Element::new("tableColumns").with("count", &table.columns.len().to_string());
            for (index, name) in table.columns.iter().enumerate() {
                let column = Element::new("tableColumn").with("id", &(index + 1).to_string());
                let column = column.with("name", &escape_title(name));
                columns.children.push(Node::Element(column));
            }
            root.children.push(Node::Element(columns));
            root.children.push(Node::Element(Element::new("tableStyleInfo")));
            self.finish_table(&mut root, table, shown, None);
            let mut text = HEAD.to_owned();
            root.write(&mut text);
            changes.parts.insert(part.clone(), text);
            added.push((part.clone(), TABLE_TYPE));

            let sheet_relations = relations_name(&parts[table.sheet]);
            let text = changes.read(package, &sheet_relations)?;
            let mut relations = Document::parse(text.as_deref().unwrap_or(&no_relations()))?;
            let id = add_relation(&mut relations, "table", &part);
            changes.parts.insert(sheet_relations, relations.write());
            ids.entry(table.sheet).or_default().push(id);
        }
        Ok(ids)
    }

    fn finish_table(
        &self,
        root: &mut Element,
        table: &TableRef,
        shown: &Table,
        known: Option<&TablePart>,
    ) {
        let now = table.sheet;
        // 書いてある名前が違うだけのファイルもあるので、変えたときだけ書く。
        if known.is_none_or(|known| known.table.name != shown.name) {
            root.set_attr("name", Some(&shown.name));
            root.set_attr("displayName", Some(&shown.name));
        }
        if known.map_or(!table.header, |known| known.table.header != table.header) {
            root.set_attr("headerRowCount", (!table.header).then_some("0"));
        }
        if known.map_or(table.totals, |known| known.table.totals != table.totals) {
            root.set_attr("totalsRowCount", table.totals.then_some("1"));
            root.set_attr("totalsRowShown", None);
        }
        if known.is_none() && !table.totals {
            root.set_attr("totalsRowShown", Some("0"));
        }

        // 絞り込み。
        let prefix = root.sibling_name("");
        let area = shown.filter_area();
        let filter = self.book.filter(now).filter(|f| table.header && f.area() == area);
        let old = root.child("autoFilter").cloned();
        let plain = || Element::new(&format!("{prefix}autoFilter")).with("ref", &area.to_string());
        let wanted = match (filter, &old) {
            (Some(filter), old) => {
                let same = old.as_ref().and_then(read_filter).is_some_and(|mut read| {
                    read.expand_dates(self.book, now);
                    read.filter == *filter
                });
                let writer = self.writer(now, prefix.clone());
                old.clone().filter(|_| same).or_else(|| Some(writer.write_filter(filter)))
            }
            (None, _) if !table.header => None,
            (None, None) => known.is_none().then(plain),
            (None, Some(old)) => {
                let moved = old.attr("ref") != Some(area.to_string());
                let taken_off = known.is_some_and(|known| known.filtered);
                Some(if moved || taken_off { plain() } else { old.clone() })
            }
        };
        let changed = wanted != old;
        if changed {
            root.retain(|child| child.local() != "autoFilter");
            if let Some(filter) = wanted {
                root.children.insert(0, Node::Element(filter));
            }
        }
        root.retain(|child| {
            let sorted = child.attr("ref").and_then(|area| Area::parse(&area));
            child.local() != "sortState"
                || (table.header
                    && sorted.is_some_and(|s| area.contains(s.first) && area.contains(s.last)))
        });

        // 集計行。
        let columns = root.child_mut("tableColumns").into_iter().flat_map(Element::elements_mut);
        for (column, element) in (table.area.first.column..).zip(columns) {
            if table.totals {
                self.finish_total(element, now, shown, Pos::new(table.area.last.row, column));
            }
        }

        // 見た目。
        let info = [
            ("name", shown.style.clone()),
            ("showFirstColumn", Some(u8::from(shown.first_column).to_string())),
            ("showLastColumn", Some(u8::from(shown.last_column).to_string())),
            ("showRowStripes", Some(u8::from(shown.row_stripes).to_string())),
            ("showColumnStripes", Some(u8::from(shown.column_stripes).to_string())),
        ];
        let usual = [None, Some("0".to_owned())];
        if root.child("tableStyleInfo").is_none()
            && info.iter().any(|(_, value)| !usual.contains(value))
        {
            let element = Element::new(&format!("{prefix}tableStyleInfo"));
            insert_after(root, element, &["tableColumns"]);
        }
        if let Some(element) = root.child_mut("tableStyleInfo") {
            let truth = |value: Option<String>| match value.as_deref() {
                Some("true") => Some("1".to_owned()),
                None | Some("false") => Some("0".to_owned()),
                _ => value,
            };
            for (name, value) in info {
                let old = element.attr(name);
                if (name == "name" && old != value) || (name != "name" && truth(old) != value) {
                    element.set_attr(name, value.as_deref());
                }
            }
        }
    }

    /// 集計行の1列。セルの中身と、テーブルの側の設定を合わせる。
    fn finish_total(&self, element: &mut Element, now: usize, shown: &Table, at: Pos) {
        let formula = self.book.formula(now, at);
        let total = self.book.table_total(now, shown, at.column);
        let label = match self.book.cell(now, at).content {
            Content::Text(text) => Some(text),
            _ => None,
        };
        let old = element.child("totalsRowFormula").map(Element::text);
        let same = |old: &String| {
            let read = from_file(old, &self.tables.now, now, at);
            formula.as_ref().is_some_and(|formula| canonical(&read) == canonical(formula))
        };
        let keeps = old.as_ref().is_some_and(same);
        let function = match (&formula, total) {
            (None, _) => None,
            _ if keeps => Some("custom"),
            (_, Some(total)) => Some(total.key()),
            _ => Some("custom"),
        };
        element.set_attr("totalsRowLabel", label.as_deref());
        element.set_attr("totalsRowFunction", function);
        if keeps {
            return;
        }
        element.retain(|child| child.local() != "totalsRowFormula");
        if let (Some("custom"), Some(formula)) = (function, formula) {
            let mut custom = Element::new(&element.sibling_name("totalsRowFormula"));
            custom.set_text(&to_file(&formula));
            insert_after(element, custom, &["calculatedColumnFormula"]);
        }
    }

    /// 印刷の範囲と繰り返しの名前を、設定に合わせる。`news` は、新しい順のシート。
    fn change_print_names(&self, root: &mut Element, news: &[(Option<usize>, Element)]) {
        for (now, sheet) in self.names.iter().enumerate() {
            let setup = self.book.print(now);
            let here = |(_, element): &(_, Element)| element.attr("name").as_ref() == Some(sheet);
            let Some(index) = news.iter().position(here).map(|index| index.to_string()) else {
                continue;
            };
            for kind in [print::PRINT_AREA, print::PRINT_TITLES] {
                let own = |element: &Element| {
                    element.attr("name").as_deref() == Some(kind)
                        && element.attr("localSheetId").as_ref() == Some(&index)
                };
                let wanted = print::write_name(kind, sheet, setup);
                let old = root.child("definedNames").and_then(|n| n.elements().find(|e| own(e)));
                let same =
                    |old: &Element| print::same_name_text(kind, &old.text(), &self.names, setup);
                if old.map_or(wanted.is_none(), same) {
                    continue;
                }
                if root.child("definedNames").is_none() {
                    let element = Element::new(&root.sibling_name("definedNames"));
                    let before = ["sheets", "functionGroups", "externalReferences"];
                    insert_after(root, element, &before);
                }
                let Some(names) = root.child_mut("definedNames") else { continue };
                names.retain(|element| !own(element));
                if let Some(text) = wanted {
                    let name = names.sibling_name("definedName");
                    let mut element = Element::new(&name).with("name", kind);
                    element.set_attr("localSheetId", Some(&index));
                    element.set_text(&text);
                    names.children.push(Node::Element(element));
                }
            }
        }
    }

    fn writer(&self, now: usize, prefix: String) -> Writer<'_> {
        Writer {
            book: self.book,
            sheet: now,
            names: &self.names,
            styles: &self.styles,
            tables: &self.tables.now,
            strict: self.strict,
            prefix,
        }
    }

    /// シートの並び・名前の一覧・再計算の印を書き直す。
    /// 今のシートの順の部品の名前と、新しい部品を返す。
    fn change_workbook(
        &self,
        package: &mut Package,
        changes: &mut Changes,
    ) -> Result<(Vec<String>, Vec<Added>)> {
        let workbook = &self.template.workbook;
        let relations_part = relations_name(workbook);
        let mut relations = package.document(&relations_part)?;
        let mut document = package.document(workbook)?;
        let root = &mut document.root;

        // 計算の順番の記録は、数式と合わないと壊れたファイルと見なされる。なくてもよい。
        // 署名は、内容を変えると無効になる。
        relations.root.retain(|r| r.attr("Type").is_none_or(|kind| !kind.ends_with("/calcChain")));
        let entry = package.document("_rels/.rels")?;
        let mut signed = entry.clone();
        signed
            .root
            .retain(|r| r.attr("Type").is_none_or(|kind| !kind.contains("/digital-signature/")));
        if signed.root.elements().count() != entry.root.elements().count() {
            changes.parts.insert("_rels/.rels".to_owned(), signed.write());
        }

        let list = root
            .child_mut("sheets")
            .ok_or_else(|| Error::Damaged("シートの一覧がありません".into()))?;
        let olds: Vec<Element> = list.elements().cloned().collect();
        let targets = package.relations(workbook)?;
        // ファイルの中での番号と、ブックでの初めの番号の対応。
        let mut firsts: Vec<Option<usize>> = Vec::new();
        for old in &olds {
            let id = old.attr_local(true, "id");
            let target = targets.iter().find(|r| Some(&r.id) == id.as_ref());
            let target = target.and_then(|relation| relation.target.as_ref());
            firsts.push(self.template.sheets.iter().position(|sheet| Some(&sheet.part) == target));
        }
        let mut next = olds
            .iter()
            .filter_map(|sheet| sheet.attr("sheetId")?.parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        let mut parts = Vec::new();
        let mut added = Vec::new();
        // 新しい並び。元のファイルでの番号を付ける。
        let mut news: Vec<(Option<usize>, Element)> = Vec::new();
        let folder = workbook.rsplit_once('/').map_or(String::new(), |(f, _)| format!("{f}/"));
        for (now, name) in self.book.sheet_names().enumerate() {
            let first = self.layout.first(now);
            let old = first.and_then(|first| firsts.iter().position(|f| *f == Some(first)));
            if let (Some(first), Some(old)) = (first, old) {
                let mut element = olds[old].clone();
                if element.attr("name").as_deref() != Some(name) {
                    element.set_attr("name", Some(name));
                }
                parts.push(self.template.sheets[first].part.clone());
                news.push((Some(old), element));
            } else {
                let part = new_name(package, changes, &format!("{folder}worksheets/"), "sheet");
                changes.parts.insert(part.clone(), String::new());
                let id = add_relation(&mut relations, "worksheet", &part);
                next += 1;
                let id_name = olds.first().and_then(|old| {
                    let start = old.start();
                    let keys = start.attributes().flatten().map(|a| a.key.as_ref().to_owned());
                    keys.into_iter().find(|key| key.ends_with(":id"))
                });
                let element = Element::new(&list.sibling_name("sheet"))
                    .with("name", name)
                    .with("sheetId", &next.to_string())
                    .with(id_name.as_deref().unwrap_or("r:id"), &id);
                added.push((part.clone(), SHEET_TYPE));
                parts.push(part);
                news.push((None, element));
            }
        }
        // 表のないシートは、元の並びで前にあったシートの後ろに置く。
        for (index, old) in olds.iter().enumerate().filter(|(index, _)| firsts[*index].is_none()) {
            let place = (0..index)
                .rev()
                .find_map(|before| news.iter().position(|(old, _)| *old == Some(before)))
                .map_or(0, |place| place + 1);
            news.insert(place, (Some(index), old.clone()));
        }
        // 消したシートへのつながりを外す。
        let gone: Vec<String> = olds
            .iter()
            .enumerate()
            .filter(|(index, _)| !news.iter().any(|(old, _)| *old == Some(*index)))
            .filter_map(|(_, old)| old.attr_local(true, "id"))
            .collect();
        relations.root.retain(|r| r.attr("Id").is_none_or(|id| !gone.contains(&id)));
        // 見えるシートが1枚もないファイルは、Excel で開けない。
        if news.iter().all(|(_, sheet)| sheet.attr("state").is_some_and(|s| s != "visible"))
            && let Some((_, sheet)) = news.first_mut()
        {
            sheet.set_attr("state", None);
        }
        let moved = |old: usize| news.iter().position(|(from, _)| *from == Some(old));
        let first_visible = news
            .iter()
            .position(|(_, sheet)| sheet.attr("state").is_none_or(|state| state == "visible"));
        list.children = news.iter().map(|(_, sheet)| Node::Element(sheet.clone())).collect();
        for view in root.child_mut("bookViews").into_iter().flat_map(Element::elements_mut) {
            for name in ["activeTab", "firstSheet"] {
                if let Some(old) = view.attr(name).and_then(|index| index.parse().ok()) {
                    let new = moved(old).or(first_visible).unwrap_or(0);
                    view.set_attr(name, Some(&new.to_string()));
                }
            }
        }
        let mut infos = self.book.name_list();
        if let Some(names) = root.child_mut("definedNames") {
            // 消した名前を外し、付け替えた名前にする。シートの番号を直す前に、元の名前で合わせる。
            names.retain(|element| {
                let Some(name) = element.attr("name").filter(|name| !name.starts_with("_xlnm."))
                else {
                    return true;
                };
                let scope = match element.attr("localSheetId") {
                    None => None,
                    Some(index) => match index.parse().ok().and_then(|i: usize| firsts.get(i)) {
                        Some(Some(first)) => Some(*first),
                        // 表のないシートの名前は、見せていない。
                        _ => return true,
                    },
                };
                let key = Some((name, scope));
                let Some(info) = infos.iter().find(|info| info.origin == key) else {
                    return false;
                };
                if info.edited {
                    element.set_attr("name", Some(&info.name));
                }
                true
            });
            self.adjust().names(names, |old| Some((*firsts.get(old)?, moved(old)?)));
        }
        self.change_print_names(root, &news);
        infos.retain(|info| info.origin.is_none() || info.edited);
        if !infos.is_empty() && root.child("definedNames").is_none() {
            let element = Element::new(&root.sibling_name("definedNames"));
            insert_after(root, element, &["sheets", "functionGroups", "externalReferences"]);
        }
        if let Some(names) = root.child_mut("definedNames") {
            for info in &infos {
                let scope = info.scope.and_then(|now| {
                    let name = self.names.get(now)?;
                    let place =
                        |(_, sheet): &(_, Element)| sheet.attr("name").as_ref() == Some(name);
                    news.iter().position(place).map(|place| place.to_string())
                });
                let found = names.elements_mut().find(|element| {
                    element.attr("name").as_ref() == Some(&info.name)
                        && element.attr("localSheetId") == scope
                });
                match found {
                    Some(element) => element.set_text(&info.refers),
                    None => {
                        let name = names.sibling_name("definedName");
                        let mut element = Element::new(&name).with("name", &info.name);
                        element.set_attr("localSheetId", scope.as_deref());
                        element.set_text(&info.refers);
                        names.children.push(Node::Element(element));
                    }
                }
            }
        }
        if root.child("definedNames").is_some_and(|names| !names.has_elements()) {
            root.retain(|element| element.local() != "definedNames");
        }
        // 計算できない数式や、計算のわずかな違いを、Excel が開いたときに直せるようにする。
        if root.child("calcPr").is_none() {
            let element = Element::new(&root.sibling_name("calcPr"));
            let before = ["sheets", "functionGroups", "externalReferences", "definedNames"];
            insert_after(root, element, &before);
        }
        if let Some(element) = root.child_mut("calcPr") {
            element.set_attr("fullCalcOnLoad", Some("1"));
        }
        changes.parts.insert(workbook.clone(), document.write());
        changes.parts.insert(relations_part, relations.write());
        for part in &added {
            changes.parts.remove(&part.0);
        }
        Ok((parts, added))
    }

    /// グラフ・図形・メモ・ピボットなどの参照を直す。
    fn change_parts(&self, package: &mut Package, changes: &mut Changes) -> Result<()> {
        let adjust = self.adjust();
        let mut seen = HashSet::new();
        for (first, sheet) in self.template.sheets.iter().enumerate() {
            if self.layout.now(first).is_none() {
                continue;
            }
            let mut waiting = vec![sheet.part.clone()];
            while let Some(from) = waiting.pop() {
                for relation in package.relations(&from)? {
                    let Some(part) = relation.target.filter(|part| package.has(part)) else {
                        continue;
                    };
                    let known = matches!(
                        relation.kind.as_str(),
                        "drawing"
                            | "chart"
                            | "chartEx"
                            | "comments"
                            | "threadedComment"
                            | "pivotTable"
                            | "ctrlProp"
                            | "vmlDrawing"
                            | "chartUserShapes"
                    );
                    if !known || !seen.insert(part.to_lowercase()) {
                        continue;
                    }
                    if relation.kind == "vmlDrawing" {
                        // メモの枠には、UTF-8 でない古いものもある。直せなければそのまま残す。
                        if let Ok(text) = package.read(&part) {
                            changes.parts.insert(part, adjust.vml(&text, first));
                        }
                        continue;
                    }
                    let mut document = package.document(&part)?;
                    adjust.element(&mut document.root, first);
                    changes.parts.insert(part.clone(), document.write());
                    waiting.push(part);
                }
            }
        }
        for relation in package.relations(&self.template.workbook)? {
            if let ("pivotCacheDefinition", Some(part)) = (relation.kind.as_str(), relation.target)
                && package.has(&part)
            {
                let mut document = package.document(&part)?;
                adjust.pivot_source(&mut document.root);
                changes.parts.insert(part, document.write());
            }
        }
        Ok(())
    }

    /// コメントを今の内容に合わせる。枠の部品を新しく付けたシートと、つながりの番号を返す。
    fn change_notes(
        &self,
        package: &mut Package,
        changes: &mut Changes,
        parts: &[String],
        added: &mut Vec<Added>,
    ) -> Result<BTreeMap<usize, String>> {
        let folder = self.template.workbook.rsplit_once('/');
        let folder = folder.map_or(String::new(), |(folder, _)| format!("{folder}/"));
        let mut frames = BTreeMap::new();
        for (now, sheet) in parts.iter().enumerate() {
            let notes = self.book.notes(now);
            let relations_part = relations_name(sheet);
            let text = changes.read(package, &relations_part)?;
            if notes.is_empty() && text.is_none() {
                continue;
            }
            let mut relations = Document::parse(text.as_deref().unwrap_or(&no_relations()))?;
            let known = relations_of(sheet, &relations.root);
            let find = |kind: &str| -> Vec<String> {
                let parts = known.iter().filter(|r| r.kind == kind);
                parts.filter_map(|r| r.target.clone()).collect()
            };
            let comments = find("comments").into_iter().next();
            let text = match &comments {
                Some(part) => changes.read(package, part)?,
                None => None,
            };
            let mut document = note::parse(text.as_deref())?;
            let difference = note::compare(document.as_ref(), notes);
            if difference.gone.is_empty() && difference.new.is_empty() {
                continue;
            }
            let part = comments.unwrap_or_else(|| {
                let part = new_name(package, changes, &folder, "comments");
                add_relation(&mut relations, "comments", &part);
                added.push((part.clone(), note::COMMENTS_TYPE));
                part
            });
            let document = document.get_or_insert_with(|| note::new_comments(MAIN));
            note::change_comments(&mut document.root, &difference);
            changes.parts.insert(part, document.write());

            let mut frame = None;
            for part in find("vmlDrawing") {
                let text = changes.read(package, &part)?.unwrap_or_default();
                if note::has_controls(&text) {
                    frame = Some((part, text));
                    break;
                }
            }
            let (part, text) = match frame {
                Some(found) => found,
                None => {
                    let folder = format!("{folder}drawings/");
                    let part = new_name_of(package, changes, &folder, "vmlDrawing", "vml");
                    frames.insert(now, add_relation(&mut relations, "vmlDrawing", &part));
                    added.push((part.clone(), note::VML_TYPE));
                    (part, note::new_vml(now + 1))
                }
            };
            changes.parts.insert(part, note::change_vml(&text, &difference));
            changes.parts.insert(relations_part, relations.write());
        }
        Ok(frames)
    }

    /// ピボットテーブルを今の内容に合わせる。アプリで直していないものは、そのまま残す。
    fn change_pivots(
        &self,
        package: &mut Package,
        changes: &mut Changes,
        parts: &[String],
        added: &mut Vec<Added>,
    ) -> Result<()> {
        // 部品をそのまま残すピボットの、元の表の写し。
        let mut used = HashSet::new();
        let mut unused = Vec::new();
        for part in &self.template.pivots {
            let now = self.layout.now(part.sheet);
            let shown = now.and_then(|now| {
                self.book.pivots(now).iter().find(|p| p.origin.as_ref() == Some(&part.part))
            });
            if now.is_none() || shown.is_some_and(|pivot| !pivot.edited) {
                used.extend(part.cache.clone());
            } else {
                unused.extend(part.cache.clone());
            }
        }
        let folder = self.template.workbook.rsplit_once('/');
        let folder = folder.map_or(String::new(), |(folder, _)| format!("{folder}/"));
        let book_relations = relations_name(&self.template.workbook);
        for (now, sheet_part) in parts.iter().enumerate() {
            let first = self.layout.first(now);
            let olds = self.template.pivots.iter().filter(|part| Some(part.sheet) == first);
            let pivots = self.book.pivots(now);
            let mut gone: Vec<&str> = Vec::new();
            for old in olds {
                if !pivots.iter().any(|pivot| pivot.origin.as_ref() == Some(&old.part)) {
                    gone.push(&old.part);
                }
            }
            let edited: Vec<&Pivot> = pivots.iter().filter(|pivot| pivot.edited).collect();
            if gone.is_empty() && edited.is_empty() {
                continue;
            }
            let sheet_relations = relations_name(sheet_part);
            let text = changes.read(package, &sheet_relations)?;
            let mut relations = Document::parse(text.as_deref().unwrap_or(&no_relations()))?;
            for pivot in edited {
                let Some(setup) = &pivot.setup else { continue };
                let report = match &pivot.report {
                    Some(report) => Some(Arc::clone(report)),
                    None => self.book.pivot_report(setup).ok().map(Arc::new),
                };
                let cache = report.as_ref().and_then(|r| super::pivot::new_cache(setup, r, MAIN));
                let (Some(report), Some(cache)) = (report, cache) else {
                    // 元の表が消えて、作り直せない。集計した値だけを残す。
                    gone.extend(pivot.origin.as_deref());
                    continue;
                };
                let caches = format!("{folder}pivotCache/");
                let cache_part = new_name(package, changes, &caches, "pivotCacheDefinition");
                let mut text = HEAD.to_owned();
                cache.write(&mut text);
                changes.parts.insert(cache_part.clone(), text);
                added.push((cache_part.clone(), super::pivot::CACHE_TYPE));

                let text = changes.read(package, &book_relations)?.unwrap_or_default();
                let mut list = Document::parse(&text)?;
                let relation = add_relation(&mut list, "pivotCacheDefinition", &cache_part);
                changes.parts.insert(book_relations.clone(), list.write());
                let text = changes.read(package, &self.template.workbook)?.unwrap_or_default();
                let mut workbook = Document::parse(&text)?;
                let id = add_pivot_cache(&mut workbook.root, &relation);
                changes.parts.insert(self.template.workbook.clone(), workbook.write());

                let (part, mut root) = match &pivot.origin {
                    Some(part) => {
                        let text = changes.read(package, part)?.unwrap_or_default();
                        (part.clone(), Document::parse(&text)?.root)
                    }
                    None => {
                        let tables = format!("{folder}pivotTables/");
                        let part = new_name(package, changes, &tables, "pivotTable");
                        added.push((part.clone(), super::pivot::TABLE_TYPE));
                        add_relation(&mut relations, "pivotTable", &part);
                        (part, Element::new("pivotTableDefinition").with("xmlns", MAIN))
                    }
                };
                super::pivot::change_pivot(&mut root, pivot, (setup, &report), id, |code| {
                    self.styles.borrow_mut().number_id(code)
                });
                let mut text = HEAD.to_owned();
                root.write(&mut text);
                changes.parts.insert(part.clone(), text);
                let mut own = Document::parse(&no_relations())?;
                add_relation(&mut own, "pivotCacheDefinition", &cache_part);
                changes.parts.insert(relations_name(&part), own.write());
            }
            let targets = relations_of(sheet_part, &relations.root);
            relations.root.retain(|relation| {
                let id = relation.attr("Id");
                let target = targets.iter().find(|r| Some(&r.id) == id.as_ref());
                let target =
                    target.filter(|r| r.kind == "pivotTable").and_then(|r| r.target.as_ref());
                target.is_none_or(|part| !gone.contains(&part.as_str()))
            });
            changes.parts.insert(sheet_relations, relations.write());
        }

        // どのピボットも使わなくなった写しを外す。
        unused.retain(|cache| !used.contains(cache));
        if unused.is_empty() {
            return Ok(());
        }
        let text = changes.read(package, &book_relations)?.unwrap_or_default();
        let mut list = Document::parse(&text)?;
        let gone: Vec<String> = relations_of(&self.template.workbook, &list.root)
            .into_iter()
            .filter(|r| r.target.as_ref().is_some_and(|part| unused.contains(part)))
            .map(|r| r.id)
            .collect();
        list.root.retain(|relation| relation.attr("Id").is_none_or(|id| !gone.contains(&id)));
        changes.parts.insert(book_relations, list.write());
        let text = changes.read(package, &self.template.workbook)?.unwrap_or_default();
        let mut workbook = Document::parse(&text)?;
        if let Some(caches) = workbook.root.child_mut("pivotCaches") {
            caches.retain(|c| c.attr_local(true, "id").is_none_or(|id| !gone.contains(&id)));
            if !caches.has_elements() {
                workbook.root.retain(|element| element.local() != "pivotCaches");
            }
        }
        changes.parts.insert(self.template.workbook.clone(), workbook.write());
        Ok(())
    }

    /// グラフを今の内容に合わせる。図を新しく付けたシートと、つながりの番号を返す。
    fn change_charts(
        &self,
        package: &mut Package,
        changes: &mut Changes,
        parts: &[String],
        added: &mut Vec<Added>,
    ) -> Result<BTreeMap<usize, String>> {
        let folder = self.template.workbook.rsplit_once('/');
        let folder = folder.map_or(String::new(), |(folder, _)| format!("{folder}/"));
        let mut new_drawings = BTreeMap::new();
        for (now, sheet_part) in parts.iter().enumerate() {
            let first = self.layout.first(now);
            let olds: Vec<_> =
                self.template.charts.iter().filter(|chart| Some(chart.sheet) == first).collect();
            let mut news: BTreeMap<ChartId, &Chart> =
                self.book.sheet_charts(now).map(|entry| (entry.id, &entry.chart)).collect();
            let old_figures: Vec<_> =
                self.template.figures.iter().filter(|part| Some(part.sheet) == first).collect();
            let figures = self.book.figures(now);
            if olds.is_empty() && news.is_empty() && old_figures.is_empty() && figures.is_empty() {
                continue;
            }
            let hidden_rows = self.book.hidden_rows(now);
            let grid = Grid { sizes: self.book.sizes(now), hidden_rows: &hidden_rows };

            // 図の部品。なければ作り、シートとつなぐ。
            let sheet_relations = relations_name(sheet_part);
            let text = changes.read(package, &sheet_relations)?;
            let mut relations = Document::parse(text.as_deref().unwrap_or(&no_relations()))?;
            let known = relations_of(sheet_part, &relations.root);
            let known = known.into_iter().find(|relation| relation.kind == "drawing");
            let drawing = match known.and_then(|relation| relation.target) {
                Some(part) => part,
                None => {
                    let part = new_name(package, changes, &format!("{folder}drawings/"), "drawing");
                    new_drawings.insert(now, add_relation(&mut relations, "drawing", &part));
                    changes.parts.insert(sheet_relations, relations.write());
                    let text = format!(
                        "{HEAD}<xdr:wsDr xmlns:xdr=\"{SHEET_DRAWING}\" xmlns:a=\"{DRAWING}\"/>"
                    );
                    changes.parts.insert(part.clone(), text);
                    added.push((part.clone(), DRAWING_TYPE));
                    part
                }
            };
            let text = changes.read(package, &drawing)?;
            let mut document = Document::parse(&text.unwrap_or_default())?;
            let drawing_relations = relations_name(&drawing);
            let text = changes.read(package, &drawing_relations)?;
            let mut relations = Document::parse(text.as_deref().unwrap_or(&no_relations()))?;

            let styles = self.styles.borrow();
            let context = Context { names: &self.names, sheet: now, palette: &styles.palette };
            let mut gone = Vec::new();
            for old in olds {
                let Some(new) = news.remove(&old.id) else {
                    gone.push(old);
                    continue;
                };
                let anchor = document.root.elements_mut().nth(old.anchor);
                if let Some(anchor) = anchor
                    && read_anchor(anchor, &grid).is_none_or(|at| !same_place(&at, &new.placement))
                {
                    write_anchor(anchor, &new.placement, &grid);
                }
                let text = changes.read(package, &old.part)?.unwrap_or_default();
                let mut chart = Document::parse(&text)?;
                let Some(before) = read_chart(&chart.root, &context) else { continue };
                let (before, wanted) = (normal(&before), normal(new));
                if before != wanted {
                    change_chart(&mut chart.root, &before, &wanted, &self.names);
                    changes.parts.insert(old.part.clone(), chart.write());
                }
            }
            let mut gone_figures = Vec::new();
            let mut kept = Vec::new();
            let mut ordered = Vec::new();
            for figure in figures {
                let old = old_figures.iter().find(|part| Some(part.anchor) == figure.origin);
                let changed = old.and_then(|old| {
                    let mut anchor = document.root.elements().nth(old.anchor)?.clone();
                    let palette = &styles.palette;
                    let picture = old.picture.as_ref();
                    let before = read_figure(&anchor, old.anchor, picture, &grid, palette)?;
                    change_figure(&mut anchor, &before, figure, &grid)
                        .then_some((old.anchor, anchor))
                });
                if let Some((at, anchor)) = changed {
                    kept.push(at);
                    ordered.push((true, anchor));
                    continue;
                }
                let relation = match &figure.body {
                    Body::Shape(_) => None,
                    Body::Picture(picture) => {
                        let same = |bytes: &Arc<[u8]>| Arc::ptr_eq(bytes, &picture.bytes);
                        let made = changes.pictures.iter().find(|(_, bytes)| same(bytes));
                        let part = match made.map(|(part, _)| part.clone()) {
                            Some(part) => part,
                            None => {
                                let (kind, content) = picture_type(picture.kind);
                                let media = format!("{folder}media/");
                                let part = new_name_of(package, changes, &media, "image", kind);
                                added.push((part.clone(), content));
                                changes.pictures.insert(part.clone(), picture.bytes.clone());
                                part
                            }
                        };
                        Some(add_relation(&mut relations, "image", &part))
                    }
                };
                let id = next_id(&document.root) + ordered.len() as u32;
                let made = new_figure(figure, id, relation.as_deref(), &grid);
                ordered.extend(made.map(|anchor| (false, anchor)));
            }
            for old in &old_figures {
                if !kept.contains(&old.anchor) {
                    gone_figures.push(*old);
                }
            }
            // 重なりの順。元からある図は元からある場所に入れ、新しい図は、すぐ手前になる図の
            // 直前に挟む。知らない図形やグラフとの上下は、動かしたものだけが変わる。
            kept.sort_unstable();
            let mut slots = kept.iter();
            let mut waiting = Vec::new();
            let mut under: BTreeMap<usize, Vec<Element>> = BTreeMap::new();
            for (was_there, anchor) in ordered {
                match was_there.then(|| slots.next()).flatten() {
                    Some(at) => {
                        if let Some(place) = document.root.elements_mut().nth(*at) {
                            *place = anchor;
                        }
                        under.insert(*at, std::mem::take(&mut waiting));
                    }
                    None => waiting.push(anchor),
                }
            }
            let mut index = 0;
            for child in std::mem::take(&mut document.root.children) {
                if matches!(child, Node::Element(_)) {
                    let at = index;
                    index += 1;
                    let made = under.remove(&at).unwrap_or_default();
                    document.root.children.extend(made.into_iter().map(Node::Element));
                    if gone.iter().any(|old| old.anchor == at)
                        || gone_figures.iter().any(|old| old.anchor == at)
                    {
                        continue;
                    }
                }
                document.root.children.push(child);
            }
            document.root.children.extend(waiting.into_iter().map(Node::Element));
            // 消した画像へのつながりは、ほかで使っていなければ消す。
            let unused: Vec<&String> = {
                let text = document.write();
                let relations = gone_figures.iter().filter_map(|old| old.relation.as_ref());
                relations.filter(|id| !text.contains(&format!("\"{id}\""))).collect()
            };
            relations.root.retain(|relation| {
                relation.attr("Id").is_none_or(|id| !unused.iter().any(|gone| **gone == id))
            });
            relations.root.retain(|relation| {
                relation.attr("Id").is_none_or(|id| !gone.iter().any(|old| old.relation == id))
            });
            for new in news.values() {
                let part = new_name(package, changes, &format!("{folder}charts/"), "chart");
                let id = add_relation(&mut relations, "chart", &part);
                let anchor = new_anchor(&document.root, &new.placement, &grid, &id);
                document.root.children.push(Node::Element(anchor));
                let mut text = HEAD.to_owned();
                new_chart(&normal(new), &self.names).write(&mut text);
                changes.parts.insert(part.clone(), text);
                added.push((part, CHART_TYPE));
            }
            changes.parts.insert(drawing, document.write());
            if relations.root.has_elements() || package.has(&drawing_relations) {
                changes.parts.insert(drawing_relations, relations.write());
            }
        }
        Ok(new_drawings)
    }

    fn write_sheet<R: BufRead, W: Write>(
        &self,
        now: usize,
        input: R,
        out: &mut W,
        watch: &Watch,
        done: f32,
    ) -> Result<()> {
        let first = self.layout.first(now);
        let adjust = self.adjust();
        let mut reader = Reader::from_reader(Feed::new(input));
        let mut buffer = Vec::new();
        let mut writer = self.writer(now, String::new());
        // 表の前と後ろの要素は、集めてから今の内容に合わせる。
        let mut text = String::new();
        let mut inside = false;
        let mut found = false;
        let mut around = Vec::new();
        loop {
            buffer.clear();
            let event = reader.read_event_into(&mut buffer)?;
            match &event {
                Event::Start(start) | Event::Empty(start) => {
                    let empty = matches!(event, Event::Empty(_));
                    if !inside {
                        text += &format!("<{}{}>", start.name().as_ref(), start.attributes_raw());
                        if let Some((prefix, _)) = start.name().as_ref().split_once(':') {
                            writer.prefix = format!("{prefix}:");
                        }
                        inside = true;
                        continue;
                    }
                    let start = start.to_owned();
                    let name = start.name().as_ref().to_owned();
                    if start.local_name().as_ref() == "sheetData" && !found {
                        found = true;
                        let mut head = std::mem::take(&mut around);
                        writer.change_head(&mut head);
                        head.iter().for_each(|element| element.write(&mut text));
                        let columns = column_styles(head.iter().find(|e| e.local() == "cols"));
                        text += &format!("<{name}>");
                        out.write_all(text.as_bytes())?;
                        text.clear();
                        let rows = (!empty).then(|| RowStream::new(&mut reader, &name, true));
                        self.write_rows(now, first, rows, &columns, out, watch, done)?;
                        text += &format!("</{name}>");
                        continue;
                    }
                    let mut element = if empty {
                        Element::from_empty(&start)
                    } else {
                        Element::read(&mut reader, &start)?
                    };
                    let keep = match (element.local(), first) {
                        // 大きさの記録は省いてよい。
                        ("dimension", _) => false,
                        ("tableParts", Some(first)) => {
                            self.keep_tables(&mut element, first);
                            element.has_elements()
                        }
                        (_, Some(first)) if !self.adjust_is_noop() => {
                            adjust.element(&mut element, first)
                        }
                        _ => true,
                    };
                    if keep {
                        around.push(element);
                    }
                }
                Event::End(end) => {
                    writer.change_tail(&mut around)?;
                    if let Some(ids) = self.new_tables.get(&now) {
                        let name = format!("{}tableParts", writer.prefix);
                        let old = around.iter().position(|e| e.local() == "tableParts");
                        let mut list = old.map_or(Element::new(&name), |old| around.remove(old));
                        for id in ids {
                            let part = Element::new(&format!("{}tablePart", writer.prefix));
                            let part = part.with("xmlns:r", RELATION).with("r:id", id);
                            list.children.push(Node::Element(part));
                        }
                        let count = list.elements().count().to_string();
                        list.set_attr("count", Some(&count));
                        place(&mut around, list);
                    }
                    if let Some(id) = self.drawings.get(&now) {
                        let drawing = Element::new(&format!("{}drawing", writer.prefix));
                        let drawing = drawing.with("xmlns:r", RELATION).with("r:id", id);
                        place(&mut around, drawing);
                    }
                    if let Some(id) = self.legacy_drawings.get(&now) {
                        let drawing = Element::new(&format!("{}legacyDrawing", writer.prefix));
                        let drawing = drawing.with("xmlns:r", RELATION).with("r:id", id);
                        around.retain(|element| element.local() != "legacyDrawing");
                        place(&mut around, drawing);
                    }
                    around.drain(..).for_each(|element| element.write(&mut text));
                    text += &format!("</{}>", end.name().as_ref());
                }
                Event::Eof => break,
                other if !inside => text.extend(raw(other)),
                _ => {}
            }
        }
        if !found {
            return Err(Error::Damaged("シートに表がありません".into()));
        }
        out.write_all(text.as_bytes())?;
        Ok(())
    }

    fn adjust_is_noop(&self) -> bool {
        self.layout.is_unchanged()
            && self.tables.renames.is_empty()
            && self.tables.names.is_empty()
            && self.tables.dropped.is_empty()
    }

    fn keep_tables(&self, element: &mut Element, first: usize) {
        if self.tables.dropped.is_empty() {
            return;
        }
        // `tableParts` は、シートのつながりと同じ順に並ぶとは限らないので、番号で合わせる。
        let Ok(mut package) = Package::open(self.template.bytes.clone()) else { return };
        let relations = package.relations(&self.template.sheets[first].part).unwrap_or_default();
        element.retain(|part| {
            let id = part.attr_local(true, "id");
            let relation = relations.iter().find(|r| Some(&r.id) == id.as_ref());
            let target = relation.and_then(|r| r.target.as_ref());
            target.is_none_or(|target| !self.tables.dropped.contains(&target.to_lowercase()))
        });
        let count = element.elements().count().to_string();
        element.set_attr("count", Some(&count));
    }

    #[allow(clippy::too_many_arguments)]
    fn write_rows<R: BufRead, W: Write>(
        &self,
        now: usize,
        first: Option<usize>,
        rows: Option<RowStream<R>>,
        columns: &ColumnStyles,
        out: &mut W,
        watch: &Watch,
        done: f32,
    ) -> Result<()> {
        let mut originals = Originals { rows, next: None, first, layout: &self.layout };
        let mut sheet = SheetWriter {
            saver: self,
            now,
            first,
            columns,
            spills: self.book.spill_areas(now),
            shared: Shared::default(),
            text: String::new(),
            letters: Vec::new(),
            hidden: self.book.hidden_rows(now),
        };
        // 値がなくても、書式や高さのために書く行。
        let sizes = self.book.sizes(now);
        let mut bare = self.book.style(now).styled_rows();
        bare.extend(sizes.heights().keys());
        bare.extend(sizes.manual_rows());
        bare.extend(&sheet.hidden);
        let mut bare = bare.into_iter().peekable();
        // 見出しに書く文字のうち、まだ書いていないもの。
        let mut headers: BTreeMap<Pos, &String> = self
            .tables
            .headers
            .iter()
            .filter(|((sheet, _), _)| *sheet == now)
            .map(|((_, at), text)| (*at, text))
            .collect();
        let mut result = Ok(());
        self.book.visit_rows(now, |row, cells| {
            result = (|| {
                let mut patched = Vec::new();
                let mut cells = cells;
                let wanted: Vec<_> =
                    headers.range(Pos::new(row, 0)..Pos::new(row + 1, 0)).collect();
                if !wanted.is_empty() {
                    patched.extend_from_slice(cells);
                    for (at, text) in wanted {
                        let content = Content::Text((*text).clone());
                        match patched.iter_mut().find(|used| used.column == at.column) {
                            Some(used) => {
                                used.cell.content = content;
                                used.result = None;
                            }
                            None => patched.push(Used {
                                column: at.column,
                                cell: content.into(),
                                result: None,
                            }),
                        }
                    }
                    patched.sort_by_key(|used| used.column);
                    cells = &patched;
                }
                headers = headers.split_off(&Pos::new(row + 1, 0));
                write_between(&mut sheet, &mut originals, &mut bare, row, out)?;
                bare.next_if_eq(&row);
                let original = originals.at(row, &mut sheet.shared)?;
                sheet.row(row, original, cells)?;
                if sheet.text.len() > 1 << 16 {
                    out.write_all(sheet.text.as_bytes())?;
                    sheet.text.clear();
                }
                if row.is_multiple_of(8192) { watch.step(done) } else { Ok(()) }
            })();
            result.is_ok()
        });
        result?;
        write_between(&mut sheet, &mut originals, &mut bare, u32::MAX, out)?;
        out.write_all(sheet.text.as_bytes())?;
        Ok(())
    }
}

/// 書いたものを、圧縮するスレッドへ渡す。
struct Pipe(SyncSender<Vec<u8>>);

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let stopped = |_| std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        self.0.send(bytes.to_vec()).map_err(stopped)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `make` が書くものを、作りながら別のスレッドで圧縮する。
fn squeeze<W: Write + Seek + Send>(
    mut zip: ZipWriter<W>,
    make: impl FnOnce(&mut Pipe) -> Result<()>,
) -> Result<ZipWriter<W>> {
    std::thread::scope(|scope| {
        // 圧縮が遅れたら、作るほうを待たせる。
        let (send, wait) = sync_channel::<Vec<u8>>(16);
        let work = scope.spawn(move || -> std::io::Result<ZipWriter<W>> {
            for bytes in wait {
                zip.write_all(&bytes)?;
            }
            Ok(zip)
        });
        let mut pipe = Pipe(send);
        let made = make(&mut pipe);
        drop(pipe);
        let done = work.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        // 書き込みの失敗（空きがないなど）は、`make` には「閉じた」としか見えない。
        let zip = done?;
        made?;
        Ok(zip)
    })
}

/// `limit` の行より前にある、値のない行を書く。
fn write_between<R: BufRead, W: Write>(
    sheet: &mut SheetWriter,
    originals: &mut Originals<R>,
    bare: &mut std::iter::Peekable<impl Iterator<Item = u32>>,
    limit: u32,
    out: &mut W,
) -> Result<()> {
    loop {
        let old = originals.peek(&mut sheet.shared)?;
        let next = old.into_iter().chain(bare.peek().copied()).min();
        let Some(row) = next.filter(|row| *row < limit) else { return Ok(()) };
        bare.next_if_eq(&row);
        let original = originals.at(row, &mut sheet.shared)?;
        sheet.row(row, original, &[])?;
        if sheet.text.len() > 1 << 16 {
            out.write_all(sheet.text.as_bytes())?;
            sheet.text.clear();
        }
    }
}

/// 元のファイルの行を、今の行の番号で取り出す。
struct Originals<'a, 'r, R> {
    rows: Option<RowStream<'r, R>>,
    next: Option<(u32, RawRow)>,
    first: Option<usize>,
    layout: &'a Layout,
}

impl<R: BufRead> Originals<'_, '_, R> {
    fn fill(&mut self, shared: &mut Shared) -> Result<()> {
        while self.next.is_none() {
            let (Some(rows), Some(first)) = (&mut self.rows, self.first) else { return Ok(()) };
            let Some(mut row) = rows.next()? else {
                self.rows = None;
                return Ok(());
            };
            // 共有された数式の大もとは、行が消えていても要る。
            for cell in &mut row.cells {
                if let Some(formula) = &mut cell.formula
                    && formula.kind == "shared"
                {
                    formula.text = shared.text(cell.at, formula).unwrap_or_default();
                }
            }
            let place = self.layout.span(first, Axis::Rows, [row.number, row.number]);
            if let Some([number, _]) = place {
                self.next = Some((number, row));
            }
        }
        Ok(())
    }

    /// 次の行の番号。
    fn peek(&mut self, shared: &mut Shared) -> Result<Option<u32>> {
        self.fill(shared)?;
        Ok(self.next.as_ref().map(|(at, _)| *at))
    }

    fn at(&mut self, row: u32, shared: &mut Shared) -> Result<Option<RawRow>> {
        self.fill(shared)?;
        Ok(self.next.take_if(|(at, _)| *at == row).map(|(_, row)| row))
    }
}

fn push_number(out: &mut String, mut number: u32) {
    let mut digits = [0; 10];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (number % 10) as u8;
        number /= 10;
        if number == 0 {
            break;
        }
    }
    out.extend(digits[at..].iter().map(|digit| char::from(*digit)));
}

struct SheetWriter<'a> {
    saver: &'a Saver<'a>,
    now: usize,
    first: Option<usize>,
    /// 列の書式。左端の列から、右端の列と書式の番号を引く。
    columns: &'a ColumnStyles,
    spills: BTreeMap<Pos, Area>,
    shared: Shared,
    text: String,
    /// 列の名前。左から順に、使った所まで。
    letters: Vec<String>,
    /// 隠れている行。
    hidden: BTreeSet<u32>,
}

/// 1つのセルの書式を決めるもの。
struct Look<'a> {
    /// 元のセルがないときの、行か列の書式の番号。
    inherited: u32,
    /// 画面で見えている書式。
    look: &'a Arc<CellStyle>,
}

impl SheetWriter<'_> {
    fn row(&mut self, row: u32, original: Option<RawRow>, cells: &[Used]) -> Result<()> {
        let saver = self.saver;
        let original = original.unwrap_or_default();
        let sheet = saver.book.style(self.now);
        let row_look = sheet.row_style(row);
        let row_style = row_look.map(|look| {
            let mut styles = saver.styles.borrow_mut();
            let base = original.style.unwrap_or(0);
            let format = styles.format(base).cloned();
            styles.with(base, look, format.as_ref())
        });
        let attributes = self.row_attributes(row, &original, row_style);
        let start = self.text.len();
        self.text += &format!("<row r=\"{row}\"{attributes}>");
        let empty = self.text.len();

        let usual = sheet.default_style();
        let mut cells = cells.iter().peekable();
        let mut styled = sheet.cells_in_row(row).peekable();
        let layout = &saver.layout;
        let first = self.first;
        let mut olds = original
            .cells
            .iter()
            .filter_map(|old| {
                let [column, _] = layout.span(first?, Axis::Columns, [old.at.column; 2])?;
                Some((column, old))
            })
            .peekable();
        loop {
            let next = [
                olds.peek().map(|(column, _)| *column),
                cells.peek().map(|used| used.column),
                styled.peek().map(|(column, _)| *column),
            ];
            let Some(column) = next.into_iter().flatten().min() else { break };
            let at = Pos::new(row, column);
            let old = olds.next_if(|(at, _)| *at == column).map(|(_, old)| old);
            let used = cells.next_if(|used| used.column == column);
            let own = styled.next_if(|(at, _)| *at == column).map(|(_, look)| look);
            let look = Look {
                inherited: row_style.unwrap_or_else(|| {
                    let found = self.columns.range(..=column).next_back();
                    found.filter(|(_, (last, _))| *last >= column).map_or(0, |(_, (_, s))| *s)
                }),
                look: own.or(row_look).or_else(|| sheet.column_style(column)).unwrap_or(&usual),
            };
            match (old, used) {
                (Some(old), Some(used)) => self.old_cell(at, old, used, look)?,
                (None, Some(used)) => {
                    // 表示形式は、画面で見えていたとおりにする。
                    let format = used.cell.format.as_ref();
                    let style = saver.styles.borrow_mut().with(look.inherited, look.look, format);
                    self.cell(at, style, used)?;
                }
                (Some(old), None) => {
                    let style = saver.styles.borrow_mut().with(old.style, look.look, None);
                    if style != 0 || look.inherited != 0 {
                        self.blank(at, style);
                    }
                }
                (None, None) => {
                    let style = saver.styles.borrow_mut().with(look.inherited, look.look, None);
                    if style != look.inherited {
                        self.blank(at, style);
                    }
                }
            }
        }
        if self.text.len() == empty {
            if attributes.is_empty() {
                self.text.truncate(start);
            } else {
                self.text.truncate(empty - 1);
                self.text += "/>";
            }
        } else {
            self.text += "</row>";
        }
        Ok(())
    }

    /// 行の属性。高さ・手で決めたか・隠すか・書式が元のままなら、書いてあるとおりに残す。
    fn row_attributes(&self, row: u32, original: &RawRow, style: Option<u32>) -> String {
        let sizes = self.saver.book.sizes(self.now);
        let usual = sizes.default_height();
        let height = sizes.row_height(row);
        let manual = sizes.is_manual_row(row);
        let old_height = original.height.map(height_px).filter(|height| *height > 0.);
        let old = old_height.unwrap_or(usual);
        let was_manual = original.custom_height && old_height.is_some();
        let hidden = self.hidden.contains(&row);
        let was_hidden = original.hidden || original.height == Some(0.);
        if height == old && manual == was_manual && hidden == was_hidden && style == original.style
        {
            return original.attributes.clone();
        }
        let mut element = Element::with_attributes("row", &original.attributes);
        let change_height =
            height != old || manual != was_manual || (!hidden && original.height == Some(0.));
        if change_height {
            let points = (manual || height != usual).then(|| height_points(height).to_string());
            element.set_attr("ht", points.as_deref());
            element.set_attr("customHeight", manual.then_some("1"));
        }
        if hidden != was_hidden || (change_height && hidden && !original.hidden) {
            element.set_attr("hidden", hidden.then_some("1"));
        }
        if style != original.style {
            element.set_attr("s", style.map(|style| style.to_string()).as_deref());
            element.set_attr("customFormat", style.map(|_| "1"));
        }
        let start = element.start();
        let text = start.attributes_raw();
        if text.is_empty() || text.starts_with(' ') { text.to_owned() } else { format!(" {text}") }
    }

    fn blank(&mut self, at: Pos, style: u32) {
        self.open(at, Some(style));
        self.text += "/>";
    }

    /// 元のファイルにもあるセル。中身が同じなら、書いてあるとおりに残す。
    fn old_cell(&mut self, at: Pos, old: &RawCell, used: &Used, look: Look) -> Result<()> {
        let saver = self.saver;
        let format = used.cell.format.as_ref();
        let style = saver.styles.borrow_mut().with(old.style, look.look, format);
        let value = old.literal(&saver.strings)?;
        let formula = old.formula.as_ref().filter(|f| f.kind != "dataTable" && !f.text.is_empty());
        let same = match (&used.cell.content, formula) {
            (Content::Formula(_) | Content::Kept(_), Some(formula)) => {
                return self.old_formula(at, old, &formula.text, &value, style, used);
            }
            (Content::Formula(_) | Content::Kept(_), None) | (_, Some(_)) => false,
            (Content::Empty, None) => used.result.as_ref().unwrap_or(&Value::Empty) == &value,
            (content, None) => *content == Content::from(value),
        };
        let moved =
            old.formula.is_some() && self.first.is_some_and(|f| saver.layout.lines_moved(f));
        if same && !moved && !old.is_blank() {
            self.keep(at, old, style, &old.inner);
            return Ok(());
        }
        self.cell(at, style, used)
    }

    /// 元の書き方のままのセル。
    fn keep(&mut self, at: Pos, old: &RawCell, style: u32, inner: &str) {
        if old.kind == "s"
            && let Some(index) = old.value.as_ref().and_then(|v| v.trim().parse::<usize>().ok())
            && let Some(used) = self.saver.used_strings.borrow_mut().get_mut(index)
        {
            *used = true;
        }
        self.start(at, style, &old.kind, &old.attributes);
        self.text += inner;
        self.text += "</c>";
    }

    fn old_formula(
        &mut self,
        at: Pos,
        old: &RawCell,
        text: &str,
        value: &Value,
        style: u32,
        used: &Used,
    ) -> Result<()> {
        let saver = self.saver;
        let Some(first) = self.first else { return self.cell(at, style, used) };
        let read = from_file(text, &saver.old_tables, first, old.at);
        let expected = saver.layout.formula(&read, Some(first));
        let current = saver.book.formula(self.now, at).unwrap_or_default();
        let kept = matches!(used.cell.content, Content::Kept(_));
        let same = if kept {
            expected == current
        } else {
            expected == current || canonical(&expected) == canonical(&current)
        };
        let by_table = mentions_table(text, &saver.old_tables);
        if !same && !by_table {
            return self.cell(at, style, used);
        }
        let mut moved = saver.adjust().formula(text, Some(first));
        // テーブルの形が変わったときは、直した書き方が今の数式と同じ意味かを確かめる。
        if by_table {
            let again = from_file(&moved, &saver.tables.now, self.now, at);
            if canonical(&again) != canonical(&current) {
                if !same {
                    return self.cell(at, style, used);
                }
                moved = to_file(&current);
            }
        }
        self.check_length(at, &moved)?;
        let formula = old.formula.clone().unwrap_or_default();
        let area = self.spills.get(&at).copied();
        let result = used.result.clone().unwrap_or_default();
        let old_area = formula.reference.as_deref().and_then(Area::parse);
        let new_area = if formula.kind == "array" {
            // 計算できない数式の範囲は、行と列の動きに合わせるだけにする。
            let shifted = old_area.and_then(|area| saver.layout.area(first, area));
            let kept_area = if kept { shifted } else { area };
            Some(kept_area.filter(|area| area.first == at).unwrap_or(Area::cell(at)))
        } else {
            None
        };
        if moved == text
            && formula.kind != "shared"
            && result == *value
            && (new_area.is_none() || new_area == old_area)
        {
            self.keep(at, old, style, &old.inner);
            return Ok(());
        }
        let mut element = match formula.kind.as_str() {
            "shared" => Element::new("f"),
            _ => Element::with_attributes("f", &formula.attributes),
        };
        if let Some(area) = new_area {
            element.set_attr("ref", Some(&area.to_string()));
        }
        element.set_text(&moved);
        let mut inner = String::new();
        element.write(&mut inner);
        self.result(at, style, &old.attributes, &inner, &result)
    }

    /// 今の内容だけから書くセル。
    fn cell(&mut self, at: Pos, style: u32, used: &Used) -> Result<()> {
        let value = match &used.cell.content {
            Content::Empty => {
                return match &used.result {
                    Some(value) => self.result(at, style, "", "", value),
                    None => {
                        self.blank(at, style);
                        Ok(())
                    }
                };
            }
            Content::Formula(_) | Content::Kept(_) => {
                let text = self.saver.book.formula(self.now, at).unwrap_or_default();
                let area = self.spills.get(&at).copied();
                let file = to_file(&text);
                self.check_length(at, &file)?;
                let result = used.result.clone().unwrap_or_default();
                let mut formula = Element::new("f");
                let mut attributes = String::new();
                if area.is_some() || needs_array(&text) {
                    let area = area.unwrap_or(Area::cell(at));
                    formula = formula.with("t", "array").with("ref", &area.to_string());
                    if let Some(number) = self.saver.dynamic.number {
                        self.saver.dynamic.used.set(true);
                        attributes = format!(" cm=\"{number}\"");
                    }
                }
                formula.set_text(&file);
                let mut inner = String::new();
                formula.write(&mut inner);
                return self.result(at, style, &attributes, &inner, &result);
            }
            Content::Number(number) => Value::Number(*number),
            Content::Text(text) => Value::Text(text.clone()),
            Content::Bool(on) => Value::Bool(*on),
            Content::Error(kind) => Value::Error(*kind),
        };
        if let Value::Text(text) = &value {
            if self.saver.strict && text.encode_utf16().count() > MAX_TEXT {
                let place = self.place(at);
                return Err(Error::Unwritable(format!(
                    "{place} の文字が長すぎます。xlsx のセルには 32,767 文字まで入ります"
                )));
            }
            self.start(at, style, "inlineStr", "");
            self.text += "<is><t xml:space=\"preserve\">";
            push_text(&mut self.text, text);
            self.text += "</t></is></c>";
            return Ok(());
        }
        self.result(at, style, "", "", &value)
    }

    fn check_length(&self, at: Pos, formula: &str) -> Result<()> {
        if self.saver.strict && formula.encode_utf16().count() > MAX_FORMULA {
            let place = self.place(at);
            return Err(Error::Unwritable(format!("{place} の数式が長すぎます（8,192 文字まで）")));
        }
        Ok(())
    }

    fn place(&self, at: Pos) -> String {
        let sheet = self.saver.book.sheet_names().nth(self.now).unwrap_or_default();
        format!("「{sheet}」の {}{}", column_name(at.column), at.row)
    }

    /// `<c` と、番地と書式の番号。
    fn open(&mut self, at: Pos, style: Option<u32>) {
        self.text += "<c r=\"";
        while self.letters.len() < at.column as usize {
            self.letters.push(column_name(self.letters.len() as u32 + 1));
        }
        self.text += &self.letters[at.column as usize - 1];
        push_number(&mut self.text, at.row);
        self.text.push('"');
        if let Some(style) = style {
            self.text += " s=\"";
            push_number(&mut self.text, style);
            self.text.push('"');
        }
    }

    fn start(&mut self, at: Pos, style: u32, kind: &str, attributes: &str) {
        self.open(at, if style == 0 { None } else { Some(style) });
        if !kind.is_empty() {
            self.text += " t=\"";
            self.text += kind;
            self.text.push('"');
        }
        self.text += attributes;
        self.text.push('>');
    }

    /// 数式と、その結果。数式がなければ、値だけ。
    fn result(
        &mut self,
        at: Pos,
        style: u32,
        attributes: &str,
        formula: &str,
        value: &Value,
    ) -> Result<()> {
        let (kind, text) = match value {
            Value::Empty => ("", String::new()),
            // 自分を参照する数式の結果を、Excel は0にする。
            Value::Error(ErrorKind::Circ) => ("", "0".to_owned()),
            Value::Number(number) if number.is_finite() => ("", plain(*number)),
            Value::Number(_) => ("e", "#NUM!".to_owned()),
            Value::Bool(on) => ("b", u8::from(*on).to_string()),
            Value::Text(text) => {
                let mut length = 0;
                let fits = |c: &char| {
                    length += c.len_utf16();
                    length <= MAX_TEXT
                };
                let text: String = text.chars().take_while(fits).collect();
                ("str", escape_text(&text))
            }
            Value::Error(kind) => {
                let text = kind.to_string();
                let known = ["#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A"];
                ("e", if known.contains(&text.as_str()) { text } else { "#VALUE!".to_owned() })
            }
        };
        self.start(at, style, kind, attributes);
        self.text += formula;
        if !matches!(value, Value::Empty) {
            self.text += "<v>";
            self.text += &text;
            self.text += "</v>";
        }
        self.text += "</c>";
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Error as IoError, ErrorKind as IoKind, SeekFrom};

    use super::*;

    /// `room` バイトまで書ける、空きの少ない入れ物。
    struct Small {
        at: u64,
        room: u64,
    }

    impl Write for Small {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.at + bytes.len() as u64 > self.room {
                return Err(IoError::from(IoKind::StorageFull));
            }
            self.at += bytes.len() as u64;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Small {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            match to {
                SeekFrom::Start(at) => self.at = at,
                SeekFrom::Current(by) => self.at = self.at.saturating_add_signed(by),
                SeekFrom::End(_) => {}
            }
            Ok(self.at)
        }
    }

    #[test]
    fn the_real_reason_of_a_failed_write_is_told() {
        let zip = || {
            let mut zip = ZipWriter::new(Small { at: 0, room: 4096 });
            zip.start_file("a", options()).unwrap();
            zip
        };
        let mut seed = 1u32;
        let failed = squeeze(zip(), |out| {
            for _ in 0..4096 {
                let noise: Vec<u8> = (0..1024)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (seed >> 24) as u8
                    })
                    .collect();
                out.write_all(&noise)?;
            }
            Ok(())
        });
        assert!(matches!(failed, Err(Error::Io(error)) if error.kind() == IoKind::StorageFull));
        // 作るほうの失敗も、そのまま伝わる。
        let failed = squeeze(zip(), |_| Err(Error::TooBig("大きい")));
        assert!(matches!(failed, Err(Error::TooBig(_))));
    }
}
