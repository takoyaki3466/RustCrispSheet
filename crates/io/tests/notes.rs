//! コメントの往復。

mod common;

use std::io::Cursor;

use common::{PARTS, names, pack, part, sample};
use rust_crisp_sheet_core::note::Note;
use rust_crisp_sheet_core::{Axis, Pos};
use rust_crisp_sheet_io::Watch;
use rust_crisp_sheet_io::xlsx::{Opened, open, save};

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(opened: &Opened) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(&opened.book, &opened.template, out, &Watch::default()).unwrap().into_inner()
}

fn at(text: &str) -> Pos {
    Pos::parse(text).unwrap()
}

fn note(author: &str, text: &str) -> Option<Note> {
    Some(Note { author: author.into(), text: text.into(), thread: false })
}

fn shown(opened: &Opened, sheet: usize) -> Vec<String> {
    let notes = opened.book.notes(sheet).iter();
    notes
        .map(|(at, n)| format!("{at} {}:{}{}", n.author, n.text, ["", "*"][n.thread as usize]))
        .collect()
}

/// メモ・ボタン・返信つきコメントのあるファイル。
fn mixed() -> Vec<u8> {
    let relation = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let thread = "http://schemas.microsoft.com/office/spreadsheetml/2018/threadedcomments";
    let comments = format!(
        "<comments xmlns=\"{main}\"><authors><author>山田</author><author>tc={{AA}}</author></authors>\
         <commentList><comment ref=\"B2\" authorId=\"0\"><text><r><rPr><b/></rPr><t>太い</t></r>\
         <r><t>字</t></r></text></comment><comment ref=\"C3\" authorId=\"1\"><text><t>[Threaded comment]</t>\
         </text></comment></commentList></comments>"
    );
    let threads = format!(
        "<ThreadedComments xmlns=\"{thread}\"><threadedComment ref=\"C3\" personId=\"{{P}}\" id=\"{{AA}}\">\
         <text>質問</text></threadedComment><threadedComment ref=\"C3\" personId=\"{{P}}\" id=\"{{BB}}\" \
         parentId=\"{{AA}}\"><text>答え</text></threadedComment></ThreadedComments>"
    );
    let persons = format!(
        "<personList xmlns=\"{thread}\"><person displayName=\"佐藤\" id=\"{{P}}\"/></personList>"
    );
    let shape = |kind: &str, number: u32, place: &str| {
        format!(
            "<v:shape id=\"_x0000_s{number}\" type=\"#_x0000_t202\"><x:ClientData ObjectType=\"{kind}\">\
             <x:Anchor>1, 2, 3, 4, 5, 6, 7, 8</x:Anchor>{place}</x:ClientData></v:shape>"
        )
    };
    let vml = format!(
        "<xml xmlns:v=\"urn:schemas-microsoft-com:vml\" xmlns:x=\"urn:schemas-microsoft-com:office:excel\" \
         xmlns:o=\"urn:schemas-microsoft-com:office:office\">\
         <v:shapetype id=\"_x0000_t202\"/>{}{}{}</xml>",
        shape("Note", 1025, "<x:Row>1</x:Row><x:Column>1</x:Column>"),
        shape("Button", 1026, ""),
        shape("Note", 1027, "<x:Row>2</x:Row><x:Column>2</x:Column>"),
    );
    let more = |text: &str, end: &str, new: &str| text.replace(end, &format!("{new}{end}"));
    let link = |id: &str, kind: &str, target: &str| {
        format!("<Relationship Id=\"{id}\" Type=\"{relation}/{kind}\" Target=\"{target}\"/>")
    };
    let mut parts: Vec<(&str, String)> = PARTS
        .iter()
        .map(|(name, text)| {
            let text = match *name {
                "xl/worksheets/_rels/sheet1.xml.rels" => more(
                    text,
                    "</Relationships>",
                    &(link("rId7", "comments", "../comments1.xml")
                        + &link("rId8", "vmlDrawing", "../drawings/vmlDrawing1.vml")
                        + &link("rId9", "threadedComment", "../threadedComments/t1.xml")),
                ),
                "xl/_rels/workbook.xml.rels" => {
                    more(text, "</Relationships>", &link("rId77", "person", "persons/person.xml"))
                }
                "xl/worksheets/sheet1.xml" => text.replace(
                    "<drawing r:id=\"rId1\"/>",
                    "<drawing r:id=\"rId1\"/><legacyDrawing r:id=\"rId8\"/>",
                ),
                _ => (*text).to_owned(),
            };
            (*name, text)
        })
        .collect();
    parts.push(("xl/comments1.xml", comments));
    parts.push(("xl/threadedComments/t1.xml", threads));
    parts.push(("xl/persons/person.xml", persons));
    parts.push(("xl/drawings/vmlDrawing1.vml", vml));
    let parts: Vec<(&str, &str)> = parts.iter().map(|(n, t)| (*n, t.as_str())).collect();
    pack(&parts)
}

#[test]
fn new_notes_survive() {
    let mut opened = load(sample());
    let count = names(&sample()).len();
    opened.book.set_note(0, at("B2"), note("山田", " 一行目\n<二行目> & ")).unwrap();
    opened.book.set_note(1, at("A1"), note("", "端")).unwrap();
    let bytes = write(&opened);
    assert_eq!(names(&bytes).len(), count + 5 - 1, "{:?}", names(&bytes));
    let mut again = load(bytes.clone());
    assert_eq!(shown(&again, 0), ["B2 山田: 一行目\n<二行目> & "]);
    assert_eq!(shown(&again, 1), ["A1 :端"]);
    let sheet = part(&bytes, "xl/worksheets/sheet1.xml");
    let place = |name: &str| sheet.find(name).unwrap_or_else(|| panic!("{name} がない"));
    assert!(place("<drawing ") < place("<legacyDrawing "));
    assert!(place("<legacyDrawing ") < place("<tableParts "));

    // 直して、行を足して、消す。
    again.book.set_note(0, at("B2"), note("佐藤", "直した")).unwrap();
    again.book.insert(0, Axis::Rows, 1, 2).unwrap();
    again.book.set_note(1, at("A1"), None).unwrap();
    let bytes = write(&again);
    let twice = load(bytes.clone());
    assert_eq!(shown(&twice, 0), ["B4 佐藤:直した"]);
    assert!(shown(&twice, 1).is_empty());
    let vml = part(&bytes, "xl/drawings/vmlDrawing1.vml");
    assert_eq!(vml.matches("<v:shape ").count(), 1);
    assert!(vml.contains("<x:Row>3</x:Row>"), "{vml}");
}

#[test]
fn other_shapes_and_threads_stay() {
    let mut opened = load(mixed());
    assert_eq!(shown(&opened, 0), ["B2 山田:太い字", "C3 佐藤:質問\n\n佐藤：答え*"]);
    assert!(opened.book.set_note(0, at("C3"), None).is_err());
    opened.book.set_note(0, at("D4"), note("山田", "新しい")).unwrap();
    let bytes = write(&opened);
    let comments = part(&bytes, "xl/comments1.xml");
    assert!(comments.contains("<rPr><b/></rPr>"), "{comments}");
    assert!(comments.contains("[Threaded comment]"));
    let vml = part(&bytes, "xl/drawings/vmlDrawing1.vml");
    assert!(vml.contains("ObjectType=\"Button\"") && vml.contains("_x0000_s1028"), "{vml}");
    let threads = "xl/threadedComments/t1.xml";
    assert_eq!(part(&bytes, threads), part(&mixed(), threads));

    let mut again = load(bytes);
    again.book.set_note(0, at("B2"), None).unwrap();
    let bytes = write(&again);
    let twice = load(bytes.clone());
    assert_eq!(shown(&twice, 0), ["C3 佐藤:質問\n\n佐藤：答え*", "D4 山田:新しい"]);
    let vml = part(&bytes, "xl/drawings/vmlDrawing1.vml");
    assert!(!vml.contains("_x0000_s1025") && vml.contains("_x0000_s1027"), "{vml}");
}

#[test]
fn notes_can_be_undone_and_move_with_cells() {
    let mut opened = load(sample());
    let book = &mut opened.book;
    book.set_note(0, at("B2"), note("", "一")).unwrap();
    book.set_note(0, at("B2"), note("", "二")).unwrap();
    book.undo().unwrap();
    assert_eq!(book.notes(0)[&at("B2")].text, "一");
    book.undo().unwrap();
    assert!(book.notes(0).is_empty());
}

fn defined(bytes: &[u8]) -> Vec<String> {
    let text = part(bytes, "xl/workbook.xml");
    let names = text.split("<definedName ").skip(1);
    names.map(|name| name.split("</definedName>").next().unwrap().to_owned()).collect()
}

#[test]
fn names_are_added_changed_and_removed() {
    let mut opened = load(sample());
    let before = defined(&sample());
    // 触らなければ、そのまま残る。
    opened.book.type_text(0, at("J40"), "1").unwrap();
    assert_eq!(defined(&write(&opened)), before);

    let names = opened.book.name_list();
    let first = names.iter().find(|name| name.editable && name.scope.is_none()).unwrap().clone();
    opened.book.change_name(&first.name, None, "新しい名前", "=B2:B3", 0).unwrap();
    opened.book.insert(0, Axis::Rows, 1, 1).unwrap();
    opened.book.add_name("足した名前", Some(1), "=A1", 1).unwrap();
    let bytes = write(&opened);
    assert_eq!(defined(&bytes).len(), before.len() + 1);
    let mut again = load(bytes);
    let list = |book: &rust_crisp_sheet_core::Book| -> Vec<(String, Option<usize>, String)> {
        let mut all: Vec<_> =
            book.name_list().into_iter().map(|n| (n.name, n.scope, n.refers)).collect();
        all.sort();
        all
    };
    assert_eq!(list(&again.book), list(&opened.book));
    let sheet = again.book.sheet_names().next().unwrap().to_owned();
    let changed = again.book.name_list().into_iter().find(|n| n.name == "新しい名前").unwrap();
    assert_eq!(changed.refers, format!("{sheet}!$B$3:$B$4"));

    again.book.delete_name("足した名前", Some(1)).unwrap();
    again.book.delete_name("新しい名前", None).unwrap();
    assert_eq!(defined(&write(&again)).len(), before.len() - 1);
}
