//! ピボットテーブル（Q6）の読み書き。
//! アプリで直したものは、項目を書き直し、値は Excel が開いたときに集計し直すようにする。

use std::sync::Arc;

use rust_crisp_sheet_core::pivot::{
    Field, Item, Items, LineKind, Measure, Part, Pivot, Report, Setup, Source, Summary,
};
use rust_crisp_sheet_core::{Area, Book, ErrorKind};

use super::styles::Styles;
use super::xml::{Element, Node};

pub const TABLE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.pivotTable+xml";
pub const CACHE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.pivotCacheDefinition+xml";

fn number(element: &Element, name: &str) -> Option<u32> {
    element.attr(name)?.parse().ok()
}

fn is_on(element: &Element, name: &str, usual: bool) -> bool {
    element.attr(name).map_or(usual, |value| matches!(value.as_str(), "1" | "true"))
}

fn is_off(element: &Element, names: &[&str]) -> bool {
    names.iter().all(|name| !is_on(element, name, false))
}

fn items_of<'a>(element: &'a Element, name: &str) -> impl Iterator<Item = &'a Element> {
    element.child(name).into_iter().flat_map(Element::elements)
}

/// ピボットテーブルを読む。場所がわからないものは `None`。直せないものは `setup` がない。
pub fn read_pivot(
    root: &Element,
    cache: Option<&Element>,
    book: &Book,
    styles: &Styles,
    (id, part, has_slicers): (u32, &str, bool),
) -> Option<Pivot> {
    let location = root.child("location")?;
    let area = Area::parse(&location.attr("ref")?)?;
    let head = number(location, "firstDataRow")?;
    let filters = items_of(root, "pageFields").count() as u32;
    let depth = items_of(root, "rowFields").count();
    let setup = cache.filter(|_| !has_slicers).and_then(|cache| {
        let setup = read_setup(root, cache, book, styles)?;
        // 絞り込みの欄が、縦に1列で並ぶものだけ。
        let rows = number(location, "rowPageCount").unwrap_or(0);
        let above = if filters > 0 { filters + 1 } else { 0 };
        // 「値」の行がある並べ方では、見出しの行が1つ多い。
        let across = setup.columns.len() as u32;
        let usual = if across == 0 { 1 } else { 1 + across + u32::from(setup.values.len() > 1) };
        (rows == filters && area.first.row > above && head == usual).then_some(setup)
    });
    let marks = items_of(root, "rowItems").map(|line| {
        let level = number(line, "r").unwrap_or(0) as usize + line.elements().count();
        match line.attr("t").as_deref() {
            Some("grand") => (LineKind::Total, 0),
            None | Some("data") if level < depth => {
                (LineKind::Group, level.saturating_sub(1) as u8)
            }
            _ => (LineKind::Leaf, level.saturating_sub(1).min(250) as u8),
        }
    });
    Some(Pivot {
        id,
        name: root.attr("name").unwrap_or_default(),
        area,
        filters,
        head,
        marks: Arc::new(marks.collect()),
        setup: setup.map(Arc::new),
        report: None,
        edited: false,
        origin: Some(part.to_owned()),
    })
}

/// 組み立て方を読む。このアプリで同じように作れないものがあれば `None`。
fn read_setup(root: &Element, cache: &Element, book: &Book, styles: &Styles) -> Option<Setup> {
    const PARTS: [&str; 13] = [
        "location",
        "pivotFields",
        "rowFields",
        "rowItems",
        "colFields",
        "colItems",
        "pageFields",
        "dataFields",
        "formats",
        "chartFormats",
        "pivotTableStyleInfo",
        "extLst",
        "AlternateContent",
    ];
    let usual = !root.name().contains(':')
        && root.elements().all(|element| PARTS.contains(&element.local()))
        && is_on(root, "compact", true)
        && is_on(root, "showMissing", true)
        && is_on(root, "showHeaders", true)
        && is_off(
            root,
            &["dataOnRows", "mergeItem", "gridDropZones", "showError", "fieldPrintTitles"],
        )
        && root.attr("missingCaption").is_none();
    if !usual {
        return None;
    }
    let place = cache.child("cacheSource")?;
    if place.attr("type").as_deref() != Some("worksheet")
        || cache.child("calculatedItems").is_some()
        || cache.child("cacheHierarchies").is_some()
    {
        return None;
    }
    let place = place.child("worksheetSource")?;
    if place.attr_local(true, "id").is_some() {
        return None;
    }
    let source = match (place.attr("name"), place.attr("sheet"), place.attr("ref")) {
        (Some(name), None, _) => {
            // ただの名前の範囲は、直せない。
            match book.read_pivot_source(&name, 0).ok()? {
                source @ Source::Table(_) => source,
                _ => return None,
            }
        }
        (None, Some(sheet), Some(area)) => {
            let sheet = book.sheet_names().nth(book.sheet_index(&sheet)?)?.to_owned();
            Source::Area { sheet, area: Area::parse(&area)? }
        }
        _ => return None,
    };
    let columns: Vec<&Element> = items_of(cache, "cacheFields").collect();
    let fields: Vec<&Element> = items_of(root, "pivotFields").collect();
    let formula = columns.iter().any(|column| column.attr("formula").is_some());
    if columns.len() != fields.len() || formula {
        return None;
    }

    let mut setup = Setup::new(source);
    // 名前とは逆に、行の見出しの総計（下端の行）が `rowGrandTotals`。
    setup.total_row = is_on(root, "rowGrandTotals", true);
    setup.total_column = is_on(root, "colGrandTotals", true);
    let mut subtotals = Vec::new();
    let read = |index: &str| {
        let index: usize = index.parse().ok()?;
        let (field, has_subtotal) = read_field(fields.get(index)?, &columns, index)?;
        Some((field, has_subtotal))
    };
    for (list, name) in [(&mut setup.rows, "rowFields"), (&mut setup.columns, "colFields")] {
        let mut made = Vec::new();
        for element in items_of(root, name) {
            let index = element.attr("x")?;
            if index == "-2" {
                // 値の見出しは、列のいちばん下にあるものだけ。
                made.push(None);
                continue;
            }
            made.push(Some(read(&index)?));
        }
        if let Some(place) = made.iter().position(Option::is_none)
            && (name == "rowFields" || place + 1 != made.len())
        {
            return None;
        }
        let made: Vec<(Field, bool)> = made.into_iter().flatten().collect();
        let inner = made.len().saturating_sub(1);
        subtotals.extend(made.iter().enumerate().map(|(at, (_, on))| (at < inner, *on)));
        list.extend(made.into_iter().map(|(field, _)| field));
    }
    // 内側に見出しを持つものの小計が、そろっているものだけ。
    let outer: Vec<bool> =
        subtotals.iter().filter(|(outer, _)| *outer).map(|(_, on)| *on).collect();
    setup.subtotals = match outer.first() {
        Some(first) if outer.iter().all(|on| on == first) => *first,
        Some(_) => return None,
        None => subtotals.iter().all(|(_, on)| *on),
    };
    for element in items_of(root, "pageFields") {
        let index = element.attr("fld")?;
        let (mut field, _) = read(&index)?;
        if let Some(item) = number(element, "item") {
            let index: usize = index.parse().ok()?;
            let item = items_of(fields[index], "items").nth(item as usize)?;
            field.only = Some(item_of(&columns, index, number(item, "x")?)??);
            field.hidden.clear();
        }
        setup.filters.push(field);
    }
    for element in items_of(root, "dataFields") {
        let summary = match element.attr("subtotal").as_deref() {
            None | Some("sum") => Summary::Sum,
            Some("count") => Summary::Count,
            Some("average") => Summary::Average,
            Some("max") => Summary::Max,
            Some("min") => Summary::Min,
            Some(_) => return None,
        };
        let plain = element.attr("showDataAs").is_none_or(|kind| kind == "normal");
        if !plain || element.has_elements() {
            return None;
        }
        let column = columns.get(number(element, "fld")? as usize)?;
        if column.child("fieldGroup").is_some_and(|group| group.child("rangePr").is_some()) {
            return None;
        }
        let mut measure = Measure::new(&name_of(column)?, summary);
        measure.caption = name_of(element);
        measure.format = number(element, "numFmtId").and_then(|id| styles.code(id)).cloned();
        setup.values.push(measure);
    }
    // 初めの呼び名のままなら、集計を変えたときに呼び名も変わるようにする。
    let named = setup.captions();
    let mut plain = setup.clone();
    plain.values.iter_mut().for_each(|value| value.caption = None);
    if plain.captions() == named {
        setup = plain;
    }
    (!setup.rows.is_empty() && !setup.values.is_empty()).then_some(setup)
}

/// 行・列・絞り込みに置いた見出しと、小計があるか。
fn read_field(element: &Element, columns: &[&Element], index: usize) -> Option<(Field, bool)> {
    const SPECIAL: [&str; 18] = [
        "insertBlankRow",
        "insertPageBreak",
        "autoShow",
        "measureFilter",
        "hideNewItems",
        "includeNewItemsInFilter",
        "sumSubtotal",
        "countASubtotal",
        "avgSubtotal",
        "maxSubtotal",
        "minSubtotal",
        "productSubtotal",
        "countSubtotal",
        "stdDevSubtotal",
        "stdDevPSubtotal",
        "varSubtotal",
        "varPSubtotal",
        "nonAutoSortDefault",
    ];
    let usual = is_on(element, "compact", true)
        && is_on(element, "outline", true)
        && is_on(element, "subtotalTop", true)
        && !is_on(element, "showAll", true)
        && is_off(element, &SPECIAL)
        && element.attr("sortType").is_none_or(|sort| sort != "descending")
        && element.child("autoSortScope").is_none();
    if !usual {
        return None;
    }
    let column = columns.get(index)?;
    let mut part = Part::Whole;
    let mut base = *column;
    if let Some(group) = column.child("fieldGroup") {
        if group.child("discretePr").is_some() {
            return None;
        }
        if let Some(range) = group.child("rangePr") {
            part = match range.attr("groupBy").as_deref() {
                Some("years") => Part::Year,
                Some("months") => Part::Month,
                _ => return None,
            };
            if !is_on(range, "autoStart", true) || !is_on(range, "autoEnd", true) {
                return None;
            }
            if let Some(at) = number(group, "base") {
                base = *columns.get(at as usize)?;
            }
        }
    }
    let mut field = Field::new(&name_of(base)?, part);
    let mut order = Vec::new();
    for item in items_of(element, "items") {
        match item.attr("t").as_deref() {
            None | Some("data") => {}
            Some("default") => continue,
            Some(_) => return None,
        }
        // 閉じてある項目や、名前を付け替えた項目は、作り直すと元に戻ってしまう。
        if !is_on(item, "sd", true) || item.attr("n").is_some() || is_on(item, "f", false) {
            return None;
        }
        // もう元の表にない項目。
        if is_on(item, "m", false) {
            continue;
        }
        let Some(found) = item_of(columns, index, number(item, "x")?)? else { continue };
        if is_on(item, "h", false) {
            field.hidden.push(found.clone());
        }
        order.push(found);
    }
    if part == Part::Whole && !Item::is_ascending(&order) {
        field.order = order;
    }
    Some((field, is_on(element, "defaultSubtotal", true)))
}

/// 項目の一覧の `x` 番目。範囲の外を表す項目は `Some(None)`。
fn item_of(columns: &[&Element], index: usize, x: u32) -> Option<Option<Item>> {
    let column = columns.get(index)?;
    if let Some(group) = column.child("fieldGroup")
        && let Some(range) = group.child("rangePr")
    {
        let list = group.child("groupItems")?;
        let count = list.elements().count() as u32;
        let text = list.elements().nth(x as usize)?.attr("v").unwrap_or_default();
        if x == 0 || x + 1 >= count {
            let blank = text.eq_ignore_ascii_case("(blank)") || text == "(空白)";
            return Some(blank.then_some(Item::Blank));
        }
        if range.attr("groupBy").as_deref() == Some("months") {
            return Some(Some(Item::Month(x)));
        }
        let digits: String = text.chars().filter(char::is_ascii_digit).collect();
        return Some(Some(Item::Year(digits.parse().ok()?)));
    }
    let item = column.child("sharedItems")?.elements().nth(x as usize)?;
    let value = item.attr("v").unwrap_or_default();
    Some(Some(match item.local() {
        "m" => Item::Blank,
        "s" => Item::Text(super::cells::unescape_control(&value)),
        "n" => Item::Number(value.parse().ok()?),
        "b" => Item::Bool(matches!(value.as_str(), "1" | "true")),
        "d" => Item::Number(rust_crisp_sheet_core::date::parse_iso(&value)?),
        "e" => Item::Error(ErrorKind::try_parse(&value)?),
        _ => return None,
    }))
}

// ---- 書く ----

/// 見出しや呼び名。`_x000A_` の形の改行などを、元の文字に戻す。
fn name_of(element: &Element) -> Option<String> {
    element.attr("name").map(|name| super::cells::unescape_control(&name))
}

/// 属性に書けない文字を `_x000A_` の形にする。
fn encode(text: &str) -> String {
    super::xml::unescape(&super::cells::escape_text(text)).replace('\n', "_x000A_")
}

fn list(name: &str, children: Vec<Element>) -> Element {
    let mut element = Element::new(name).with("count", &children.len().to_string());
    element.children = children.into_iter().map(Node::Element).collect();
    element
}

/// 次の日。Excel の最後の日（9999年12月31日）より後にはしない。
fn day_after(serial: f64) -> f64 {
    (serial.floor() + 1.).min(2_958_465.)
}

fn day(serial: f64) -> String {
    let (year, month, day) = rust_crisp_sheet_core::date::parts(serial).unwrap_or((1900, 1, 1));
    let seconds = ((serial - serial.floor()) * 86_400.).round().min(86_399.) as u32;
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
}

fn is_date(items: &Items) -> bool {
    let known = items.format.as_deref().is_some_and(rust_crisp_sheet_core::format::is_date);
    let fits = |item: &Item| match item {
        Item::Number(number) => rust_crisp_sheet_core::date::parts(*number).is_some(),
        _ => true,
    };
    known && items.all.iter().all(fits)
}

/// 項目の一覧。値の種類の印は、Excel が読むときに確かめる。
fn shared_items(items: &Items) -> Element {
    let dates = is_date(items);
    let mut numbers: Vec<f64> = Vec::new();
    let (mut texts, mut blanks) = (false, false);
    let children: Vec<Element> = items
        .all
        .iter()
        .map(|item| match item {
            Item::Number(number) => {
                numbers.push(*number);
                if dates {
                    Element::new("d").with("v", &day(*number))
                } else {
                    Element::new("n").with("v", &number.to_string())
                }
            }
            Item::Blank => {
                blanks = true;
                Element::new("m")
            }
            Item::Bool(on) => {
                texts = true;
                Element::new("b").with("v", if *on { "1" } else { "0" })
            }
            Item::Error(kind) => {
                texts = true;
                Element::new("e").with("v", &kind.to_string())
            }
            item => {
                texts = true;
                Element::new("s").with("v", &encode(&item.label(None)))
            }
        })
        .collect();
    let mut element = list("sharedItems", children);
    let mut set = |name: &str, value: &str| element.set_attr(name, Some(value));
    if blanks {
        set("containsBlank", "1");
    }
    if !texts {
        set("containsString", "0");
        if !blanks {
            set("containsSemiMixedTypes", "0");
        }
    }
    let low = numbers.iter().copied().fold(f64::INFINITY, f64::min);
    let high = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !numbers.is_empty() {
        if texts {
            set("containsMixedTypes", "1");
        }
        if dates {
            set("containsDate", "1");
            if !texts {
                set("containsNonDate", "0");
            }
            set("minDate", &day(low));
            set("maxDate", &day(day_after(high)));
        } else {
            set("containsNumber", "1");
            if numbers.iter().all(|number| number.fract() == 0.) {
                set("containsInteger", "1");
            }
            set("minValue", &low.to_string());
            set("maxValue", &high.to_string());
        }
    }
    element
}

/// 年や月の分け方。`parent` は、同じ日付を年で分けた列の番号。
fn group(items: &Items, part: Part, base: usize, parent: Option<usize>) -> Element {
    let (low, high) = items.range.unwrap_or((1., 1.));
    let (start, end) = (low.floor(), day_after(high));
    let mut range = Element::new("rangePr")
        .with("groupBy", if part == Part::Year { "years" } else { "months" });
    range.set_attr("startDate", Some(&day(start)));
    range.set_attr("endDate", Some(&day(end)));
    let edge = |serial: f64| {
        let (year, month, day) = rust_crisp_sheet_core::date::parts(serial).unwrap_or((1900, 1, 1));
        format!("{year}/{month}/{day}")
    };
    let first = match items.all.contains(&Item::Blank) {
        true => "(空白)".to_owned(),
        false => format!("<{}", edge(start)),
    };
    let mut texts = vec![first];
    texts.extend(group_items(items, part).iter().map(|item| item.label(None)));
    texts.push(format!(">{}", edge(end)));
    let texts = texts.iter().map(|text| Element::new("s").with("v", text)).collect();
    let mut element = Element::new("fieldGroup");
    if let Some(parent) = parent {
        element.set_attr("par", Some(&parent.to_string()));
    }
    element.set_attr("base", Some(&base.to_string()));
    element.children.push(Node::Element(range));
    element.children.push(Node::Element(list("groupItems", texts)));
    element
}

/// 両端を除いた、年か月のすべての項目。
fn group_items(items: &Items, part: Part) -> Vec<Item> {
    if part == Part::Month {
        return (1..=12).map(Item::Month).collect();
    }
    let (low, high) = items.range.unwrap_or((1., 1.));
    let year =
        |serial: f64| rust_crisp_sheet_core::date::parts(serial).map_or(1900, |(year, ..)| year);
    (year(low)..=year(high)).map(Item::Year).collect()
}

/// 見出しが、キャッシュの何番目の列か。年と月の両方で分けるときは、年の列を後ろに足す。
struct Columns {
    /// `Setup::fields` の順。
    fields: Vec<usize>,
    /// 後ろに足した列の、元の列と見出しの番号。
    extra: Vec<(usize, usize)>,
    values: Vec<usize>,
}

fn place_columns(setup: &Setup, report: &Report) -> Columns {
    let find = |name: &str| {
        let name = name.to_lowercase();
        report.headers.iter().position(|header| header.to_lowercase() == name).unwrap_or_default()
    };
    let fields: Vec<&Field> = setup.fields().collect();
    let mut extra = Vec::new();
    let mut places = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let column = find(&field.name);
        let has_month =
            fields.iter().any(|other| other.part == Part::Month && find(&other.name) == column);
        if field.part == Part::Year && has_month {
            extra.push((column, index));
            places.push(report.headers.len() + extra.len() - 1);
        } else {
            places.push(column);
        }
    }
    let values = setup.values.iter().map(|value| find(&value.name)).collect();
    Columns { fields: places, extra, values }
}

/// 元の表の写し（値は持たない）。Excel が開いたときに作り直す。
pub fn new_cache(setup: &Setup, report: &Report, main: &str) -> Option<Element> {
    let mut place = Element::new("worksheetSource");
    match &setup.source {
        Source::Area { sheet, area } => {
            place.set_attr("ref", Some(&area.to_string()));
            place.set_attr("sheet", Some(sheet));
        }
        Source::Table(name) => place.set_attr("name", Some(name)),
        Source::Lost => return None,
    }
    let columns = place_columns(setup, report);
    let fields: Vec<&Field> = setup.fields().collect();
    let mut made = Vec::new();
    for (index, header) in report.headers.iter().enumerate() {
        let mut element =
            Element::new("cacheField").with("name", &encode(header)).with("numFmtId", "0");
        let used = columns.fields.iter().position(|column| *column == index);
        match used.map(|used| (fields[used], &report.fields[used])) {
            Some((field, items)) if field.part == Part::Whole => {
                if is_date(items) {
                    element.set_attr("numFmtId", Some("14"));
                }
                element.children.push(Node::Element(shared_items(items)));
            }
            Some((field, items)) => {
                element.set_attr("numFmtId", Some("14"));
                let (low, high) = items.range.unwrap_or((1., 1.));
                let mut shared = Element::new("sharedItems")
                    .with("containsNonDate", "0")
                    .with("containsDate", "1")
                    .with("containsString", "0");
                if items.all.contains(&Item::Blank) {
                    shared.set_attr("containsBlank", Some("1"));
                } else {
                    shared.set_attr("containsSemiMixedTypes", Some("0"));
                }
                shared.set_attr("minDate", Some(&day(low)));
                shared.set_attr("maxDate", Some(&day(day_after(high))));
                element.children.push(Node::Element(shared));
                let parent = columns.extra.iter().position(|(base, _)| *base == index);
                let parent = parent.map(|at| report.headers.len() + at);
                element.children.push(Node::Element(group(items, field.part, index, parent)));
            }
            None => element.children.push(Node::Element(Element::new("sharedItems"))),
        }
        made.push(element);
    }
    for (base, field) in &columns.extra {
        let mut element = Element::new("cacheField")
            .with("name", &encode(&fields[*field].caption()))
            .with("numFmtId", "0")
            .with("databaseField", "0");
        let items = &report.fields[*field];
        element.children.push(Node::Element(group(items, Part::Year, *base, None)));
        made.push(element);
    }
    let mut source = Element::new("cacheSource").with("type", "worksheet");
    source.children.push(Node::Element(place));
    let mut root = Element::new("pivotCacheDefinition")
        .with("xmlns", main)
        .with("saveData", "0")
        .with("refreshOnLoad", "1")
        .with("createdVersion", "6")
        .with("refreshedVersion", "6")
        .with("minRefreshableVersion", "3");
    root.children.push(Node::Element(source));
    root.children.push(Node::Element(list("cacheFields", made)));
    Some(root)
}

/// 前の行（か列）と同じ項目を省いた書き方。
fn lines(
    lines: &[rust_crisp_sheet_core::pivot::Line],
    several: bool,
    in_columns: bool,
) -> Vec<Element> {
    let mut before: &[u32] = &[];
    let x = |value: usize| {
        let element = Element::new("x");
        if value == 0 { element } else { element.with("v", &value.to_string()) }
    };
    let mut made = Vec::with_capacity(lines.len());
    for line in lines {
        let mut element = Element::new("i");
        let several = several && in_columns;
        if line.kind == LineKind::Total {
            element.set_attr("t", Some("grand"));
        } else if line.kind == LineKind::Group && in_columns {
            element.set_attr("t", Some("default"));
        }
        let is_plain = element.attr("t").is_none();
        let mut same = line.path.iter().zip(before).take_while(|(a, b)| a == b).count();
        if !is_plain {
            same = same.min(line.path.len().saturating_sub(1));
        } else if several && line.value > 0 {
            same = line.path.len();
        }
        if same > 0 {
            element.set_attr("r", Some(&same.to_string()));
        }
        if several && line.value > 0 {
            element.set_attr("i", Some(&line.value.to_string()));
        }
        let own = line.path[same..].iter().map(|item| Node::Element(x(*item as usize)));
        element.children.extend(own);
        if several && is_plain {
            element.children.push(Node::Element(x(line.value)));
        }
        if line.kind == LineKind::Total {
            element.children.push(Node::Element(x(0)));
        }
        before = &line.path;
        made.push(element);
    }
    made
}

/// ピボットテーブルの部品を、今の内容に書き直す。新しいものでは、空の要素から始める。
pub fn change_pivot(
    root: &mut Element,
    pivot: &Pivot,
    (setup, report): (&Setup, &Report),
    cache_id: u32,
    mut format_id: impl FnMut(&Arc<str>) -> Option<u32>,
) {
    const REWRITTEN: [&str; 11] = [
        "location",
        "pivotFields",
        "rowFields",
        "rowItems",
        "colFields",
        "colItems",
        "pageFields",
        "dataFields",
        "formats",
        "chartFormats",
        "AlternateContent",
    ];
    if root.attr("dataCaption").is_none() {
        for (name, value) in [
            ("applyNumberFormats", "0"),
            ("applyBorderFormats", "0"),
            ("applyFontFormats", "0"),
            ("applyPatternFormats", "0"),
            ("applyAlignmentFormats", "0"),
            ("applyWidthHeightFormats", "1"),
            ("dataCaption", "値"),
            ("updatedVersion", "6"),
            ("minRefreshableVersion", "3"),
            ("useAutoFormatting", "1"),
            ("itemPrintTitles", "1"),
            ("createdVersion", "6"),
            ("indent", "0"),
            ("outline", "1"),
            ("outlineData", "1"),
            ("multipleFieldFilters", "0"),
        ] {
            root.set_attr(name, Some(value));
        }
        let style = Element::new("pivotTableStyleInfo")
            .with("name", "PivotStyleLight16")
            .with("showRowHeaders", "1")
            .with("showColHeaders", "1")
            .with("showRowStripes", "0")
            .with("showColStripes", "0")
            .with("showLastColumn", "1");
        root.children.push(Node::Element(style));
        // 「値」だけの行を出さない。
        let shown = Element::new("x14:pivotTableDefinition")
            .with("hideValuesRow", "1")
            .with("xmlns:xm", "http://schemas.microsoft.com/office/excel/2006/main");
        let mut extension = Element::new("ext")
            .with("uri", "{962EF5D1-5CA2-4c93-8EF4-DBF5C05439D2}")
            .with("xmlns:x14", "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main");
        extension.children.push(Node::Element(shown));
        let mut extensions = Element::new("extLst");
        extensions.children.push(Node::Element(extension));
        root.children.push(Node::Element(extensions));
    }
    root.set_attr("name", Some(&pivot.name));
    root.set_attr("cacheId", Some(&cache_id.to_string()));
    root.set_attr("rowGrandTotals", (!setup.total_row).then_some("0"));
    root.set_attr("colGrandTotals", (!setup.total_column).then_some("0"));
    root.retain(|element| !REWRITTEN.contains(&element.local()));

    let several = setup.values.len() > 1;
    let mut parts = Vec::new();
    let flat = setup.columns.is_empty() && several;
    let mut location = Element::new("location")
        .with("ref", &pivot.area.to_string())
        .with("firstHeaderRow", if flat { "0" } else { "1" })
        .with("firstDataRow", &pivot.head.to_string())
        .with("firstDataCol", "1");
    if pivot.filters > 0 {
        location.set_attr("rowPageCount", Some(&pivot.filters.to_string()));
        location.set_attr("colPageCount", Some("1"));
    }
    parts.push(location);

    let columns = place_columns(setup, report);
    let fields: Vec<&Field> = setup.fields().collect();
    let (row_count, column_count) = (setup.rows.len(), setup.columns.len());
    let count = report.headers.len() + columns.extra.len();
    // 1つに絞った項目の番号。
    let mut only = vec![None; fields.len()];
    let made = (0..count).map(|index| {
        let used = columns.fields.iter().position(|column| *column == index);
        let mut element = Element::new("pivotField");
        if let Some(used) = used {
            let axis = match used {
                used if used < row_count => "axisRow",
                used if used < row_count + column_count => "axisCol",
                _ => "axisPage",
            };
            element.set_attr("axis", Some(axis));
        }
        if columns.values.contains(&index) {
            element.set_attr("dataField", Some("1"));
        }
        element.set_attr("showAll", Some("0"));
        let Some(used) = used else { return element };
        let (field, items) = (fields[used], &report.fields[used]);
        if field.part != Part::Whole && index < report.headers.len() {
            element.set_attr("name", Some(&encode(&field.caption())));
        }
        if !setup.subtotals {
            element.set_attr("defaultSubtotal", Some("0"));
        }
        if field.part == Part::Whole && is_date(items) {
            element.set_attr("numFmtId", Some("14"));
        }
        // 項目の番号。年や月では、両端の外を表す項目が、一覧の初めと終わりにある。
        let mut places: Vec<(usize, Option<&Item>)> = Vec::new();
        if field.part == Part::Whole {
            places.extend(items.all.iter().enumerate().map(|(at, item)| (at, Some(item))));
        } else {
            let groups = group_items(items, field.part);
            for item in &items.all {
                let place = groups.iter().position(|known| known == item);
                places.push((place.map_or(0, |place| place + 1), Some(item)));
            }
            for place in 0..groups.len() + 2 {
                if !places.iter().any(|(known, _)| *known == place) {
                    places.push((place, None));
                }
            }
        }
        let is_page = used >= row_count + column_count;
        let mut list_items: Vec<Element> = Vec::new();
        for (at, (place, item)) in places.iter().enumerate() {
            let mut element = Element::new("item");
            if let Some(item) = item {
                match &field.only {
                    Some(wanted) if is_page => {
                        if wanted == *item {
                            only[used] = Some(at);
                        }
                    }
                    _ if !field.shows(item) => element.set_attr("h", Some("1")),
                    _ => {}
                }
            }
            element.set_attr("x", Some(&place.to_string()));
            list_items.push(element);
        }
        if is_page && list_items.iter().any(|item| item.attr("h").is_some()) {
            element.set_attr("multipleItemSelectionAllowed", Some("1"));
        }
        if setup.subtotals {
            list_items.push(Element::new("item").with("t", "default"));
        }
        element.children.push(Node::Element(list("items", list_items)));
        element
    });
    let made: Vec<Element> = made.collect();
    parts.push(list("pivotFields", made));

    let field = |index: String| Element::new("field").with("x", &index);
    let named = |range: std::ops::Range<usize>| -> Vec<Element> {
        columns.fields[range].iter().map(|index| field(index.to_string())).collect()
    };
    parts.push(list("rowFields", named(0..row_count)));
    parts.push(list("rowItems", lines(&report.rows, several, false)));
    let mut across = named(row_count..row_count + column_count);
    if several {
        across.push(field("-2".to_owned()));
    }
    if !across.is_empty() {
        parts.push(list("colFields", across));
    }
    parts.push(list("colItems", lines(&report.columns, several, true)));
    if !setup.filters.is_empty() {
        let first = row_count + column_count;
        let pages = (first..fields.len()).map(|used| {
            let mut page = Element::new("pageField").with("fld", &columns.fields[used].to_string());
            if let Some(item) = only[used] {
                page.set_attr("item", Some(&item.to_string()));
            }
            page.with("hier", "-1")
        });
        parts.push(list("pageFields", pages.collect()));
    }
    let captions = setup.captions();
    let values = setup.values.iter().zip(&report.formats).zip(&columns.values).zip(&captions);
    let values = values.map(|(((value, format), column), caption)| {
        let mut element = Element::new("dataField")
            .with("name", &encode(caption))
            .with("fld", &column.to_string());
        if value.summary != Summary::Sum {
            element.set_attr("subtotal", Some(value.summary.key()));
        }
        element.set_attr("baseField", Some("0"));
        element.set_attr("baseItem", Some("0"));
        if let Some(id) = format.as_ref().and_then(&mut format_id) {
            element.set_attr("numFmtId", Some(&id.to_string()));
        }
        element
    });
    parts.push(list("dataFields", values.collect()));
    // 見た目と拡張の前に置く決まり。
    root.children.splice(0..0, parts.into_iter().map(Node::Element));
}
