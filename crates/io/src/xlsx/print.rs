//! 印刷の設定（Q1）の読み書き。範囲と繰り返しはブックの名前に、残りはシートに書いてある。

use rust_crisp_sheet_core::Area;
use rust_crisp_sheet_core::address::{Axis, Pos, column_name};
use rust_crisp_sheet_core::print::{Margins, PrintSetup, Scale};
use rust_crisp_sheet_core::refs::quote_sheet;

use super::sheet::{child, find, is_on, number, place, read_reference, write_reference};
use super::xml::Element;

pub const PRINT_AREA: &str = "_xlnm.Print_Area";
pub const PRINT_TITLES: &str = "_xlnm.Print_Titles";

/// シートの部品にある分を読む。`head` は表より前、`tail` は後ろの要素。
pub fn read_print(head: &[Element], tail: &[Element]) -> PrintSetup {
    let mut setup = PrintSetup::default();
    if let Some(options) = find(tail, "printOptions") {
        setup.gridlines = is_on(options, "gridLines");
        setup.headings = is_on(options, "headings");
        setup.center_across = is_on(options, "horizontalCentered");
        setup.center_down = is_on(options, "verticalCentered");
    }
    if let Some(margins) = find(tail, "pageMargins") {
        let read = |name, usual| {
            number::<f64>(margins, name).filter(|n| (0. ..20.).contains(n)).unwrap_or(usual)
        };
        let usual = setup.margins;
        setup.margins = Margins {
            left: read("left", usual.left),
            right: read("right", usual.right),
            top: read("top", usual.top),
            bottom: read("bottom", usual.bottom),
            header: read("header", usual.header),
            footer: read("footer", usual.footer),
        };
    }
    let page = find(tail, "pageSetup");
    if let Some(page) = page {
        // 紙を書いていなければ、レターになる決まり。
        setup.paper = number(page, "paperSize").unwrap_or(1);
        setup.landscape = page.attr("orientation").is_some_and(|way| way == "landscape");
        setup.across_first = page.attr("pageOrder").is_some_and(|order| order == "overThenDown");
    }
    setup.scale = if fits(head) {
        let pages = |name| page.and_then(|page| number(page, name)).unwrap_or(1);
        Scale::Fit { wide: pages("fitToWidth"), tall: pages("fitToHeight") }
    } else {
        Scale::Percent(page.and_then(|page| number(page, "scale")).unwrap_or(100))
    };
    if let Some(text) = find(tail, "headerFooter") {
        let read = |name| text.child(name).map(Element::text).unwrap_or_default();
        (setup.header, setup.footer) = (read("oddHeader"), read("oddFooter"));
    }
    let breaks = |name| {
        let list = find(tail, name).into_iter().flat_map(Element::elements);
        // 手で入れた分け目だけ。残りは Excel が計算したもの。
        list.filter(|one| is_on(one, "man")).filter_map(|one| number(one, "id")).collect()
    };
    (setup.row_breaks, setup.column_breaks) = (breaks("rowBreaks"), breaks("colBreaks"));
    setup
}

fn fits(head: &[Element]) -> bool {
    let sheet = find(head, "sheetPr").and_then(|sheet| sheet.child("pageSetUpPr"));
    sheet.is_some_and(|page| is_on(page, "fitToPage"))
}

/// 表より前にある印を、設定に合わせる。
pub fn write_head(head: &mut Vec<Element>, prefix: &str, setup: &PrintSetup) {
    let fit = matches!(setup.scale, Scale::Fit { .. });
    if fits(head) == fit {
        return;
    }
    let make = |name: &str| Element::new(&format!("{prefix}{name}"));
    if find(head, "sheetPr").is_none() {
        place(head, make("sheetPr"));
    }
    let Some(sheet) = head.iter_mut().find(|e| e.local() == "sheetPr") else { return };
    if sheet.child("pageSetUpPr").is_none() {
        child(sheet, make("pageSetUpPr"));
    }
    if let Some(page) = sheet.child_mut("pageSetUpPr") {
        page.set_attr("fitToPage", fit.then_some("1"));
    }
}

/// `name` の要素。なければ、決まった場所に足す。
fn own<'a>(list: &'a mut Vec<Element>, prefix: &str, name: &str) -> &'a mut Element {
    let known = |element: &Element| element.local() == name;
    if !list.iter().any(known) {
        place(list, Element::new(&format!("{prefix}{name}")));
    }
    let at = list.iter().position(known).unwrap_or(0);
    &mut list[at]
}

/// 表より後ろの要素を、設定に合わせる。違わないものには触れない。
pub fn write_tail(tail: &mut Vec<Element>, prefix: &str, setup: &PrintSetup) {
    let old = read_print(&[], tail);
    let make = |name: &str| Element::new(&format!("{prefix}{name}"));
    let on = |on: bool| on.then_some("1");
    let options = |s: &PrintSetup| (s.gridlines, s.headings, s.center_across, s.center_down);
    if options(&old) != options(setup) {
        let element = own(tail, prefix, "printOptions");
        element.set_attr("gridLines", on(setup.gridlines));
        element.set_attr("headings", on(setup.headings));
        element.set_attr("horizontalCentered", on(setup.center_across));
        element.set_attr("verticalCentered", on(setup.center_down));
    }
    if old.margins != setup.margins {
        let element = own(tail, prefix, "pageMargins");
        let m = setup.margins;
        for (name, inch) in [
            ("left", m.left),
            ("right", m.right),
            ("top", m.top),
            ("bottom", m.bottom),
            ("header", m.header),
            ("footer", m.footer),
        ] {
            element.set_attr(name, Some(&inch.to_string()));
        }
    }
    let page = |s: &PrintSetup| (s.paper, s.landscape, s.across_first);
    let same_scale = {
        let page = find(&*tail, "pageSetup");
        let read = |name, usual| page.and_then(|page| number::<u32>(page, name)).unwrap_or(usual);
        match setup.scale {
            Scale::Percent(percent) => read("scale", 100) == percent,
            Scale::Fit { wide, tall } => {
                (read("fitToWidth", 1), read("fitToHeight", 1)) == (wide, tall)
            }
        }
    };
    if page(&old) != page(setup) || !same_scale {
        let element = own(tail, prefix, "pageSetup");
        if (old.paper, old.landscape) != (setup.paper, setup.landscape) {
            // プリンターごとの記録に、前の紙と向きが残っている。
            element.set_attr("r:id", None);
        }
        element.set_attr("paperSize", Some(&setup.paper.to_string()));
        let way = if setup.landscape { "landscape" } else { "portrait" };
        element.set_attr("orientation", Some(way));
        element.set_attr("pageOrder", setup.across_first.then_some("overThenDown"));
        match setup.scale {
            Scale::Percent(percent) => {
                element.set_attr("scale", Some(&percent.to_string()));
            }
            Scale::Fit { wide, tall } => {
                element.set_attr("fitToWidth", Some(&wide.to_string()));
                element.set_attr("fitToHeight", Some(&tall.to_string()));
            }
        }
    }
    for (name, was, now, limit) in [
        ("rowBreaks", &old.row_breaks, &setup.row_breaks, Axis::Columns.limit()),
        ("colBreaks", &old.column_breaks, &setup.column_breaks, Axis::Rows.limit()),
    ] {
        if was == now {
            continue;
        }
        tail.retain(|element| element.local() != name);
        if now.is_empty() {
            continue;
        }
        let count = now.len().to_string();
        let mut list = make(name).with("count", &count).with("manualBreakCount", &count);
        for line in now {
            let one = make("brk").with("id", &line.to_string());
            child(&mut list, one.with("max", &(limit - 1).to_string()).with("man", "1"));
        }
        place(tail, list);
    }
    if (&old.header, &old.footer) != (&setup.header, &setup.footer) {
        let element = own(tail, prefix, "headerFooter");
        // 決まった順に並べる。偶数ページと先頭ページの分は、そのまま残す。
        element.retain(|part| !matches!(part.local(), "oddHeader" | "oddFooter"));
        let mut parts = Vec::new();
        for (name, text) in [("oddHeader", &setup.header), ("oddFooter", &setup.footer)] {
            if !text.is_empty() {
                let mut part = make(name);
                part.set_text(text);
                parts.push(super::xml::Node::Element(part));
            }
        }
        element.children.splice(0..0, parts);
        tail.retain(|element| element.local() != "headerFooter" || element.has_elements());
    }
}

/// `,` で分ける。シートの名前の中の `,` では分けない。
fn split(text: &str) -> Vec<&str> {
    let (mut quoted, mut start, mut parts) = (false, 0, Vec::new());
    for (at, char) in text.char_indices() {
        match char {
            '\'' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

pub fn read_areas(text: &str, sheets: &[String]) -> Vec<Area> {
    split(text).into_iter().filter_map(|part| Some(read_reference(part, sheets)?.area)).collect()
}

/// 行か列の、始まりと終わり。
type Span = Option<(u32, u32)>;

/// 繰り返す行と列。
pub fn read_titles(text: &str, sheets: &[String]) -> (Span, Span) {
    let (mut rows, mut columns) = (None, None);
    for area in read_areas(text, sheets) {
        if area.first.column == 1 && area.last.column == Axis::Columns.limit() {
            rows = Some((area.first.row, area.last.row));
        } else if area.first.row == 1 && area.last.row == Axis::Rows.limit() {
            columns = Some((area.first.column, area.last.column));
        }
    }
    (rows, columns)
}

/// 名前に書く内容。書くものがなければ `None`。
pub fn write_name(kind: &str, sheet: &str, setup: &PrintSetup) -> Option<String> {
    let parts: Vec<String> = if kind == PRINT_AREA {
        setup.areas.iter().map(|area| write_reference(Some(sheet), *area)).collect()
    } else {
        let name = quote_sheet(sheet);
        let columns = setup
            .title_columns
            .map(|(a, b)| format!("{name}!${}:${}", column_name(a), column_name(b)));
        let rows = setup.title_rows.map(|(a, b)| format!("{name}!${a}:${b}"));
        columns.into_iter().chain(rows).collect()
    };
    (!parts.is_empty()).then(|| parts.join(","))
}

/// 名前の内容が、設定と同じか。書き方だけの違いは無視する。
pub fn same_name_text(kind: &str, text: &str, sheets: &[String], setup: &PrintSetup) -> bool {
    if kind == PRINT_AREA {
        let whole = |area: &Area| (Pos::new(area.first.row, area.first.column), area.last);
        let (old, now) = (read_areas(text, sheets), &setup.areas);
        old.iter().map(whole).eq(now.iter().map(whole))
    } else {
        read_titles(text, sheets) == (setup.title_rows, setup.title_columns)
    }
}
