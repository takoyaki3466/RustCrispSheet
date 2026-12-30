//! コメント（Excel の「メモ」）の読み書き。
//!
//! 文字は `comments*.xml`、枠は `vmlDrawing*.vml` にある。枠の部品にはボタンなどの部品も
//! 同居するので、作り直さず、変わったメモの枠だけを差し替える。

use std::collections::{BTreeMap, HashMap};

use rust_crisp_sheet_core::Pos;
use rust_crisp_sheet_core::note::{Note, Notes};

use super::cells::{escape_text, rich_text};
use super::package::Package;
use super::xml::{Document, Element, Node, escape};
use crate::error::Result;

pub const COMMENTS_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml";
pub const VML_TYPE: &str = "application/vnd.openxmlformats-officedocument.vmlDrawing";

/// ブックの中の、返信つきコメントを書いた人の名前。
pub fn read_persons(package: &mut Package, workbook: &str) -> HashMap<String, String> {
    let relations = package.relations(workbook).unwrap_or_default();
    let mut found = HashMap::new();
    for part in relations.into_iter().filter(|r| r.kind == "person").filter_map(|r| r.target) {
        let Ok(document) = package.document(&part) else { continue };
        for person in document.root.elements() {
            if let (Some(id), Some(name)) = (person.attr("id"), person.attr("displayName")) {
                found.insert(id, name);
            }
        }
    }
    found
}

/// シートのコメント。壊れていれば、ないものとして表を見せる。
pub fn read_notes(package: &mut Package, sheet: &str, persons: &HashMap<String, String>) -> Notes {
    let mut notes = Notes::new();
    let relations = package.relations(sheet).unwrap_or_default();
    for relation in &relations {
        if let ("comments", Some(part)) = (relation.kind.as_str(), &relation.target)
            && let Ok(document) = package.document(part)
        {
            notes.extend(notes_in(&document.root).into_iter().map(|(at, note, _)| (at, note)));
        }
    }
    let mut threads: BTreeMap<Pos, Note> = BTreeMap::new();
    for relation in &relations {
        let ("threadedComment", Some(part)) = (relation.kind.as_str(), &relation.target) else {
            continue;
        };
        let Ok(document) = package.document(part) else { continue };
        for comment in document.root.elements().filter(|e| e.local() == "threadedComment") {
            let Some(at) = comment.attr("ref").and_then(|at| Pos::parse(&at)) else { continue };
            let author = comment.attr("personId").and_then(|id| persons.get(&id).cloned());
            let author = author.unwrap_or_default();
            let text = comment.child("text").map(Element::text).unwrap_or_default();
            match threads.get_mut(&at) {
                Some(note) => {
                    note.text += "\n\n";
                    if !author.is_empty() {
                        note.text += &format!("{author}：");
                    }
                    note.text += &text;
                }
                None => drop(threads.insert(at, Note { author, text, thread: true })),
            }
        }
    }
    notes.extend(threads);
    notes
}

/// `comments*.xml` の中のコメントと、その要素が何番目か。
fn notes_in(root: &Element) -> Vec<(Pos, Note, usize)> {
    let authors: Vec<String> = root
        .child("authors")
        .into_iter()
        .flat_map(Element::elements)
        .map(|author| author.text())
        .collect();
    let list = root.child("commentList").into_iter().flat_map(Element::elements).enumerate();
    list.filter_map(|(index, comment)| {
        let at = comment.attr("ref").and_then(|at| Pos::parse(&at))?;
        let author = comment.attr("authorId").and_then(|id| id.parse::<usize>().ok());
        let author = author.and_then(|id| authors.get(id).cloned()).unwrap_or_default();
        let text = comment.child("text").map(rich_text).unwrap_or_default();
        // 返信つきコメントの身代わりには、この形の名前が付いている。
        let thread = author.starts_with("tc={");
        Some((at, Note { author, text, thread }, index))
    })
    .collect()
}

pub struct Difference {
    pub gone: Vec<Pos>,
    /// 新しく付けたものと、中身の変わったもの。
    pub new: Vec<(Pos, Note)>,
}

/// ファイルのコメントと、今のコメントの違い。返信つきのものは比べない。
pub fn compare(comments: Option<&Document>, now: &Notes) -> Difference {
    let old = comments.map(|document| notes_in(&document.root)).unwrap_or_default();
    let own = |note: &Note| !note.thread;
    let same = |at: &Pos, note: &Note| {
        old.iter().any(|(from, old, _)| from == at && (old == note || old.thread))
    };
    Difference {
        gone: old
            .iter()
            .filter(|(at, note, _)| own(note) && !now.get(at).is_some_and(own))
            .map(|(at, ..)| *at)
            .collect(),
        new: now
            .iter()
            .filter(|(at, note)| own(note) && !same(at, note))
            .map(|(at, note)| (*at, note.clone()))
            .collect(),
    }
}

pub fn new_comments(namespace: &str) -> Document {
    let text = format!("<comments xmlns=\"{namespace}\"><authors/><commentList/></comments>");
    // 決まった文字なので、必ず読める。
    Document::parse(&text).unwrap_or_else(|_| unreachable!("コメントのひな形が壊れている"))
}

/// `comments*.xml` を今の内容にする。変えていないコメントは、書式も含めて残す。
pub fn change_comments(root: &mut Element, difference: &Difference) {
    let touched = |at: &Pos| {
        difference.gone.contains(at) || difference.new.iter().any(|(place, _)| place == at)
    };
    let comment_name = root.sibling_name("comment");
    let author_name = root.sibling_name("author");
    let (text_name, t_name) = (root.sibling_name("text"), root.sibling_name("t"));
    if root.child("authors").is_none() {
        let element = Element::new(&root.sibling_name("authors"));
        root.children.insert(0, Node::Element(element));
    }
    let mut numbers = Vec::new();
    if let Some(authors) = root.child_mut("authors") {
        let mut names: Vec<String> = authors.elements().map(Element::text).collect();
        for (_, note) in &difference.new {
            let number = names.iter().position(|name| *name == note.author);
            numbers.push(number.unwrap_or_else(|| {
                let mut element = Element::new(&author_name);
                element.children.push(Node::Raw(escape_text(&note.author)));
                authors.children.push(Node::Element(element));
                names.push(note.author.clone());
                names.len() - 1
            }));
        }
    }
    let list_name = root.sibling_name("commentList");
    if root.child("commentList").is_none() {
        root.children.push(Node::Element(Element::new(&list_name)));
    }
    let Some(list) = root.child_mut("commentList") else { return };
    let place = |element: &Element| element.attr("ref").and_then(|at| Pos::parse(&at));
    list.retain(|comment| place(comment).is_none_or(|at| !touched(&at)));
    for ((at, note), number) in difference.new.iter().zip(numbers) {
        let mut t = Element::new(&t_name).with("xml:space", "preserve");
        t.children.push(Node::Raw(escape_text(&note.text)));
        let mut text = Element::new(&text_name);
        text.children.push(Node::Element(t));
        let mut comment = Element::new(&comment_name)
            .with("ref", &at.to_string())
            .with("authorId", &number.to_string());
        comment.children.push(Node::Element(text));
        // 場所の順に並べる。
        let after = list.children.iter().position(|child| match child {
            Node::Element(old) => place(old).is_some_and(|old| old > *at),
            Node::Raw(_) => false,
        });
        list.children.insert(after.unwrap_or(list.children.len()), Node::Element(comment));
    }
}

/// メモの枠のない、新しい部品。`block` は、図形の番号の千の位（シートごとに変える）。
pub fn new_vml(block: usize) -> String {
    format!(
        "<xml xmlns:v=\"urn:schemas-microsoft-com:vml\" \
         xmlns:o=\"urn:schemas-microsoft-com:office:office\" \
         xmlns:x=\"urn:schemas-microsoft-com:office:excel\">\
         <o:shapelayout v:ext=\"edit\"><o:idmap v:ext=\"edit\" data=\"{block}\"/></o:shapelayout>\
         {SHAPE_TYPE}</xml>"
    )
}

const SHAPE_TYPE: &str = "<v:shapetype id=\"_x0000_t202\" coordsize=\"21600,21600\" o:spt=\"202\" \
    path=\"m,l,21600r21600,l21600,xe\"><v:stroke joinstyle=\"miter\"/>\
    <v:path gradientshapeok=\"t\" o:connecttype=\"rect\"/></v:shapetype>";

/// 枠を足し引きする。中身だけ変わったメモの枠は、大きさと場所を残す。
pub fn change_vml(text: &str, difference: &Difference) -> String {
    let mut out = String::with_capacity(text.len());
    let mut framed = Vec::new();
    let mut last = 0u64;
    let mut rest = text;
    while let Some(start) = rest.find("<v:shape ") {
        let Some(length) = rest[start..].find("</v:shape>") else { break };
        let end = start + length + "</v:shape>".len();
        let shape = &rest[start..end];
        out.push_str(&rest[..start]);
        let note = shape.contains("ObjectType=\"Note\"");
        match place_of(shape).filter(|_| note) {
            Some(at) if difference.gone.contains(&at) => {}
            at => {
                framed.extend(at);
                out.push_str(shape);
            }
        }
        if let Some(number) = shape_number(shape) {
            last = last.max(number);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    let block = attribute_after(&out, "<o:idmap ", "data")
        .and_then(|data| data.split(',').next()?.trim().parse::<u64>().ok());
    last = last.max(block.unwrap_or(1) * 1024);
    let mut added = String::new();
    if !out.contains("_x0000_t202") {
        added += SHAPE_TYPE;
    }
    for (at, _) in difference.new.iter().filter(|(at, _)| !framed.contains(at)) {
        last += 1;
        added += &new_shape(*at, last);
    }
    let end = out.rfind("</xml>").unwrap_or(out.len());
    out.insert_str(end, &added);
    out
}

fn attribute_after(text: &str, tag: &str, name: &str) -> Option<String> {
    let start = text.find(tag)?;
    let tag = &text[start..start + text[start..].find('>')?];
    let (_, value) = tag.split_once(&format!(" {name}=\""))?;
    Some(value.split('"').next()?.to_owned())
}

fn shape_number(shape: &str) -> Option<u64> {
    let start = shape.find("_s")? + 2;
    let digits: String = shape[start..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn place_of(shape: &str) -> Option<Pos> {
    let number = |tag: &str| -> Option<u32> {
        let start = shape.find(&format!("<x:{tag}>"))? + tag.len() + 4;
        shape[start..].split('<').next()?.trim().parse().ok()
    };
    Some(Pos::new(number("Row")? + 1, number("Column")? + 1))
}

/// セルの右上に出る枠。
fn new_shape(at: Pos, number: u64) -> String {
    let (row, column) = (at.row - 1, at.column - 1);
    let top = row.saturating_sub(1);
    let left = (column + 1).min(rust_crisp_sheet_core::address::MAX_COLUMNS - 3);
    let bottom = (top + 5).min(rust_crisp_sheet_core::address::MAX_ROWS - 1);
    let anchor = format!("{left}, 15, {top}, 10, {}, 15, {bottom}, 4", left + 2);
    let id = escape(&format!("_x0000_s{number}"));
    format!(
        "<v:shape id=\"{id}\" type=\"#_x0000_t202\" \
         style='position:absolute;margin-left:60pt;margin-top:1.5pt;width:108pt;height:60pt;\
         z-index:1;visibility:hidden' fillcolor=\"#ffffe1\" o:insetmode=\"auto\">\
         <v:fill color2=\"#ffffe1\"/><v:shadow color=\"black\" obscured=\"t\"/>\
         <v:path o:connecttype=\"none\"/><v:textbox style='mso-direction-alt:auto'>\
         <div style='text-align:left'></div></v:textbox><x:ClientData ObjectType=\"Note\">\
         <x:MoveWithCells/><x:SizeWithCells/><x:Anchor>{anchor}</x:Anchor>\
         <x:AutoFill>False</x:AutoFill><x:Row>{row}</x:Row><x:Column>{column}</x:Column>\
         </x:ClientData></v:shape>"
    )
}

/// メモかボタンなどの枠の部品か。ヘッダーの画像の部品とは分ける。
pub fn has_controls(text: &str) -> bool {
    text.contains("<x:ClientData")
}

pub fn parse(text: Option<&str>) -> Result<Option<Document>> {
    text.map(Document::parse).transpose()
}
