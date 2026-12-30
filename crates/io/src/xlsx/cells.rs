//! シートの中の、行とセルの並びを読む。

use std::borrow::Cow;
use std::io::BufRead;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use rust_crisp_sheet_core::{ErrorKind, Pos, Value, date};

use super::xml::{Element, MAX_DEPTH, attribute, local, raw, unescape};
use crate::error::{Error, Result};

#[derive(Clone, Debug, Default)]
pub struct RawRow {
    pub number: u32,
    /// `r` と `spans` 以外の属性。先頭に空白を含む。
    pub attributes: String,
    /// 行の書式。`customFormat` があるときだけ。
    pub style: Option<u32>,
    /// 高さ（pt）。
    pub height: Option<f32>,
    /// 手で決めた高さか。`customHeight` と `ht` の両方があるときだけ。
    pub custom_height: bool,
    pub hidden: bool,
    pub cells: Vec<RawCell>,
}

#[derive(Clone, Debug)]
pub struct RawCell {
    pub at: Pos,
    pub style: u32,
    pub kind: Cow<'static, str>,
    /// `r`・`s`・`t` 以外の属性。先頭に空白を含む。
    pub attributes: String,
    pub formula: Option<RawFormula>,
    /// `<v>` の文字。文字の並びなら、その番号。
    pub value: Option<String>,
    /// セルに直接書かれた文字。
    pub inline: Option<String>,
    /// `<c>` の中身。書いてあるとおり。`keep` のときだけ持つ。
    pub inner: String,
}

#[derive(Clone, Debug, Default)]
pub struct RawFormula {
    pub text: String,
    pub kind: String,
    pub shared: Option<u32>,
    pub reference: Option<String>,
    /// `<f` の後ろの、書いてあるとおりの属性。
    pub attributes: String,
}

impl RawCell {
    /// 番号ではない、値の入ったセルか。
    pub fn is_blank(&self) -> bool {
        self.formula.is_none() && self.value.is_none() && self.inline.is_none()
    }

    /// ファイルにある値。数式なら、残っている結果。
    pub fn literal(&self, strings: &[String]) -> Result<Value> {
        if let Some(text) = &self.inline {
            return Ok(Value::Text(text.clone()));
        }
        let Some(value) = &self.value else { return Ok(Value::Empty) };
        Ok(match &*self.kind {
            "s" => {
                let text = value.trim().parse().ok().and_then(|index: usize| strings.get(index));
                let text = text.ok_or_else(|| {
                    Error::Damaged(format!("{} の文字の番号が正しくありません", self.at))
                })?;
                Value::Text(text.clone())
            }
            "str" | "inlineStr" => Value::Text(unescape_control(value)),
            "b" => Value::Bool(matches!(value.trim(), "1" | "true")),
            "e" => {
                ErrorKind::try_parse(value).map_or_else(|| Value::Text(value.clone()), Value::Error)
            }
            "d" => date::parse_iso(value.trim())
                .map_or_else(|| Value::Text(value.clone()), Value::Number),
            _ if value.trim().is_empty() => Value::Empty,
            _ => match value.trim().parse::<f64>() {
                Ok(number) if number.is_finite() => Value::Number(number),
                _ => Value::Text(value.clone()),
            },
        })
    }
}

/// `<sheetData>` の中を、1行ずつ読む。
pub struct Rows<'a, R> {
    pub(super) reader: &'a mut Reader<R>,
    buffer: Vec<u8>,
    pub(super) last: u32,
    keep: bool,
    /// 行の並びの一部だけか。終わりのタグがなくてよい。
    part: bool,
    /// 行を包む要素（`mc:AlternateContent` など）の深さ。
    depth: usize,
    /// 最後に読んだ行に、番号が書いてあったか。
    pub(super) numbered: bool,
}

impl<'a, R: BufRead> Rows<'a, R> {
    pub fn new(reader: &'a mut Reader<R>, keep: bool) -> Self {
        Self { reader, buffer: Vec::new(), last: 0, keep, part: false, depth: 0, numbered: true }
    }

    /// 切り出した行だけの文字を読む。`last` は、前の行の番号。
    pub fn part(reader: &'a mut Reader<R>, last: u32, keep: bool) -> Self {
        Self { last, part: true, ..Self::new(reader, keep) }
    }

    /// 次の行。`</sheetData>` まで読んだら `None`。
    pub fn next(&mut self) -> Result<Option<RawRow>> {
        loop {
            self.buffer.clear();
            match self.reader.read_event_into(&mut self.buffer)? {
                Event::Start(start) if start.local_name().as_ref() == "row" => {
                    let mut row = read_row(&start, self.last, &mut self.numbered)?;
                    self.last = row.number;
                    self.read_cells(&mut row)?;
                    return Ok(Some(row));
                }
                Event::Empty(start) if start.local_name().as_ref() == "row" => {
                    let row = read_row(&start, self.last, &mut self.numbered)?;
                    self.last = row.number;
                    return Ok(Some(row));
                }
                Event::End(end) if end.local_name().as_ref() == "sheetData" => return Ok(None),
                Event::Eof if self.part && self.depth == 0 => return Ok(None),
                Event::Eof => return Err(Error::Damaged("シートが途中で終わっています".into())),
                Event::Start(_) => self.depth += 1,
                Event::End(_) => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
        }
    }

    fn read_cells(&mut self, row: &mut RawRow) -> Result<()> {
        let mut last = 0;
        loop {
            self.buffer.clear();
            match self.reader.read_event_into(&mut self.buffer)? {
                Event::Start(start) if start.local_name().as_ref() == "c" => {
                    let mut cell = read_cell(&start, row.number, last)?;
                    last = cell.at.column;
                    self.read_inner(&mut cell)?;
                    row.cells.push(cell);
                }
                Event::Empty(start) if start.local_name().as_ref() == "c" => {
                    let cell = read_cell(&start, row.number, last)?;
                    last = cell.at.column;
                    row.cells.push(cell);
                }
                Event::End(end) if end.local_name().as_ref() == "row" => {
                    // 順番どおりに並んでいないファイルもある。
                    if !row.cells.is_sorted_by(|a, b| a.at < b.at) {
                        row.cells.sort_by_key(|cell| cell.at);
                        row.cells.dedup_by_key(|cell| cell.at);
                    }
                    return Ok(());
                }
                Event::Eof => return Err(Error::Damaged("行が途中で終わっています".into())),
                _ => {}
            }
        }
    }

    fn read_inner(&mut self, cell: &mut RawCell) -> Result<()> {
        #[derive(PartialEq)]
        enum In {
            Nothing,
            Formula,
            Value,
        }
        let mut place = In::Nothing;
        loop {
            self.buffer.clear();
            let event = self.reader.read_event_into(&mut self.buffer)?;
            match &event {
                Event::Start(start) | Event::Empty(start) => {
                    let empty = matches!(event, Event::Empty(_));
                    match start.local_name().as_ref() {
                        "f" => {
                            cell.formula = Some(read_formula(start));
                            if !empty {
                                place = In::Formula;
                            }
                        }
                        "v" => {
                            cell.value = Some(String::new());
                            if !empty {
                                place = In::Value;
                            }
                        }
                        "is" if !empty => {
                            if self.keep {
                                push_start(&mut cell.inner, start, false);
                            }
                            let text = self.read_inline(cell)?;
                            cell.inline = Some(text);
                            continue;
                        }
                        name => {
                            let inline = name == "is";
                            let start = start.to_owned();
                            let element = if empty {
                                Element::from_empty(&start)
                            } else {
                                Element::read(self.reader, &start)?
                            };
                            if inline {
                                cell.inline = Some(rich_text(&element));
                            }
                            if self.keep {
                                element.write(&mut cell.inner);
                            }
                            continue;
                        }
                    }
                    if self.keep {
                        push_start(&mut cell.inner, start, empty);
                    }
                }
                Event::End(end) => {
                    if end.local_name().as_ref() == "c" {
                        return Ok(());
                    }
                    place = In::Nothing;
                    if self.keep {
                        cell.inner.push_str("</");
                        cell.inner.push_str(end.name().as_ref());
                        cell.inner.push('>');
                    }
                }
                Event::Eof => return Err(Error::Damaged("セルが途中で終わっています".into())),
                // 数と番号は、ここを通る。
                Event::Text(text) if place == In::Value => {
                    if let Some(value) = &mut cell.value {
                        value.push_str(text);
                    }
                    if self.keep {
                        cell.inner.push_str(text);
                    }
                }
                other => {
                    let Some(text) = raw(other) else { continue };
                    let target = match place {
                        In::Formula => cell.formula.as_mut().map(|formula| &mut formula.text),
                        In::Value => cell.value.as_mut(),
                        In::Nothing => None,
                    };
                    if let Some(target) = target {
                        match other {
                            Event::GeneralRef(_) => target.push_str(&unescape(&text)),
                            Event::Text(_) => target.push_str(&text),
                            Event::CData(data) => target.push_str(data),
                            _ => {}
                        }
                    }
                    if self.keep {
                        cell.inner.push_str(&text);
                    }
                }
            }
        }
    }

    /// `<is>` の中の文字。`rich_text` と同じものを、要素を作らずに集める。
    fn read_inline(&mut self, cell: &mut RawCell) -> Result<String> {
        #[derive(Clone, Copy, PartialEq)]
        enum In {
            Whole,
            Run,
            Text,
            Other,
        }
        let mut open = vec![In::Whole];
        let mut out = String::new();
        // 書いてあるとおりの文字。`&amp;` などは、つながりが切れた所でまとめて戻す。
        let mut written = String::new();
        let flush = |written: &mut String, out: &mut String| {
            if written.contains('&') {
                out.push_str(&unescape(written));
            } else {
                out.push_str(written);
            }
            written.clear();
        };
        loop {
            self.buffer.clear();
            let event = self.reader.read_event_into(&mut self.buffer)?;
            let here = open.last().copied().unwrap_or(In::Other);
            match &event {
                Event::Start(start) | Event::Empty(start) => {
                    let empty = matches!(event, Event::Empty(_));
                    flush(&mut written, &mut out);
                    if self.keep {
                        push_start(&mut cell.inner, start, empty);
                    }
                    if empty {
                        continue;
                    }
                    if open.len() >= MAX_DEPTH {
                        return Err(Error::Damaged("要素の入れ子が深すぎます".into()));
                    }
                    open.push(match (here, start.local_name().as_ref()) {
                        (In::Whole | In::Run, "t") => In::Text,
                        (In::Whole, "r") => In::Run,
                        _ => In::Other,
                    });
                }
                Event::End(end) => {
                    flush(&mut written, &mut out);
                    if self.keep {
                        cell.inner.push_str("</");
                        cell.inner.push_str(end.name().as_ref());
                        cell.inner.push('>');
                    }
                    open.pop();
                    if open.is_empty() {
                        return Ok(if out.contains("_x") { unescape_control(&out) } else { out });
                    }
                }
                Event::Eof => return Err(Error::Damaged("セルが途中で終わっています".into())),
                other => {
                    let Some(text) = raw(other) else { continue };
                    if here == In::Text {
                        match other {
                            Event::Text(_) | Event::GeneralRef(_) => written.push_str(&text),
                            Event::CData(data) => {
                                flush(&mut written, &mut out);
                                out.push_str(data);
                            }
                            _ => flush(&mut written, &mut out),
                        }
                    }
                    if self.keep {
                        cell.inner.push_str(&text);
                    }
                }
            }
        }
    }
}

fn push_start(out: &mut String, start: &BytesStart, empty: bool) {
    out.push('<');
    out.push_str(start.name().as_ref());
    out.push_str(start.attributes_raw());
    out.push_str(if empty { "/>" } else { ">" });
}

fn read_row(start: &BytesStart, last: u32, numbered: &mut bool) -> Result<RawRow> {
    *numbered = false;
    let mut row = RawRow { number: last + 1, ..RawRow::default() };
    let mut custom = false;
    let mut custom_height = false;
    let mut style = None;
    for attribute in start.attributes().with_checks(false).flatten() {
        let key = attribute.key.as_ref();
        match key {
            "r" => {
                *numbered = true;
                row.number = attribute
                    .value
                    .trim()
                    .parse()
                    .map_err(|_| Error::Damaged("行の番号が正しくありません".into()))?;
            }
            "spans" => {}
            _ => {
                match key {
                    "s" => style = attribute.value.parse().ok(),
                    "ht" => row.height = attribute.value.parse().ok(),
                    "customHeight" => custom_height = matches!(&*attribute.value, "1" | "true"),
                    "hidden" => row.hidden = matches!(&*attribute.value, "1" | "true"),
                    "customFormat" => custom = matches!(&*attribute.value, "1" | "true"),
                    _ => {}
                }
                row.attributes.push_str(&format!(" {key}=\"{}\"", attribute.value));
            }
        }
    }
    row.style = style.filter(|_| custom);
    row.custom_height = custom_height && row.height.is_some();
    if row.number <= last || !Pos::new(row.number, 1).is_valid() {
        return Err(Error::Damaged("行の番号が正しくありません".into()));
    }
    Ok(row)
}

fn read_cell(start: &BytesStart, row: u32, last: u32) -> Result<RawCell> {
    let mut cell = RawCell {
        at: Pos::new(row, last + 1),
        style: 0,
        kind: Cow::Borrowed(""),
        attributes: String::new(),
        formula: None,
        value: None,
        inline: None,
        inner: String::new(),
    };
    for attribute in start.attributes().with_checks(false).flatten() {
        match attribute.key.as_ref() {
            "r" => {
                cell.at =
                    Pos::parse(&attribute.value).filter(|at| at.row == row).ok_or_else(|| {
                        Error::Damaged(format!(
                            "セルの番地「{}」が正しくありません",
                            attribute.value
                        ))
                    })?;
            }
            "s" => cell.style = attribute.value.parse().unwrap_or(0),
            "t" => {
                // よくある種類では、文字を写さない。
                let known = ["s", "inlineStr", "str", "n", "b", "e"];
                cell.kind = match known.into_iter().find(|kind| *kind == attribute.value) {
                    Some(kind) => Cow::Borrowed(kind),
                    None => Cow::Owned(attribute.value.into_owned()),
                };
            }
            key => cell.attributes.push_str(&format!(" {key}=\"{}\"", attribute.value)),
        }
    }
    if !cell.at.is_valid() {
        return Err(Error::TooBig("1,048,576 行、16,384 列まで"));
    }
    Ok(cell)
}

fn read_formula(start: &BytesStart) -> RawFormula {
    RawFormula {
        text: String::new(),
        kind: attribute(start, "t").unwrap_or_default(),
        shared: attribute(start, "si").and_then(|index| index.parse().ok()),
        reference: attribute(start, "ref"),
        attributes: start.attributes_raw().to_owned(),
    }
}

/// 部分ごとに書式の違う文字を、1つにつなぐ。ふりがな（`rPh`）は含めない。
pub fn rich_text(element: &Element) -> String {
    let mut out = String::new();
    for child in element.elements() {
        match child.local() {
            "t" => out.push_str(&child.text()),
            "r" => {
                for text in child.elements().filter(|part| part.local() == "t") {
                    out.push_str(&text.text());
                }
            }
            _ => {}
        }
    }
    unescape_control(&out)
}

/// `_x000D_` のような書き方を、もとの文字にする。
pub fn unescape_control(text: &str) -> String {
    if !text.contains("_x") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("_x") {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let code = rest
            .get(2..6)
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .filter(|_| rest.as_bytes().get(6) == Some(&b'_'))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .and_then(char::from_u32);
        match code {
            Some(c) => {
                out.push(c);
                rest = &rest[7..];
            }
            None => {
                out.push_str("_x");
                rest = &rest[2..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// XML に書けない文字を `_x0001_` の形にし、`< & >` を置き換える。
pub fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_text(&mut out, text);
    out
}

/// `escape_text` の結果を `out` に足す。
pub fn push_text(out: &mut String, text: &str) {
    // ほとんどの文字は、そのまま書ける。U+FFFE と U+FFFF は 0xEF で始まる。
    let plain = |byte: u8| byte >= b' ' && !matches!(byte, b'&' | b'<' | b'>' | b'_' | 0xEF);
    if text.bytes().all(plain) {
        out.push_str(text);
        return;
    }
    for (at, c) in text.char_indices() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' | '\t' => out.push(c),
            '\0'..='\x1F' | '\u{FFFE}' | '\u{FFFF}' => {
                out.push_str(&format!("_x{:04X}_", c as u32));
            }
            // もともと「_x0041_」と書いてある文字を、別の文字に変えない。
            '_' => {
                let mark: String = text[at..].chars().take(7).collect();
                let read_as_mark = unescape_control(&mark) != mark;
                out.push_str(if read_as_mark { "_x005F_" } else { "_" });
            }
            _ => out.push(c),
        }
    }
}

/// 文字の一覧を読む。
pub fn read_strings<R: BufRead>(input: R) -> Result<Vec<String>> {
    let mut reader = Reader::from_reader(input);
    let mut buffer = Vec::new();
    let mut found = Vec::new();
    loop {
        buffer.clear();
        match reader.read_event_into(&mut buffer)? {
            Event::Start(start) if local(start.name().as_ref()) == "si" => {
                let start = start.to_owned();
                found.push(rich_text(&Element::read(&mut reader, &start)?));
            }
            Event::Empty(start) if local(start.name().as_ref()) == "si" => {
                found.push(String::new());
            }
            Event::Eof => return Ok(found),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_survive() {
        for text in
            ["a\rb", "\u{1}", "_x000D_", "_x", "a_x0041_b", "_x005F_x", "x_y", "<&>\n\t", "_X0041_"]
        {
            let written = escape_text(text);
            assert_eq!(unescape_control(&unescape(&written)), text, "{written}");
        }
    }

    #[test]
    fn rows_are_read_with_or_without_places() {
        let text = "<sheetData><row><c><v>1</v></c><c r=\"C1\" s=\"2\" t=\"str\"><f>A1&amp;\"&lt;\"</f>\
                    <v>x &amp; y</v></c></row><row r=\"5\" ht=\"20\" spans=\"1:3\"/>\
                    <row r=\"6\"><c r=\"A6\" t=\"inlineStr\"><is><r><t>a</t></r><rPh><t>フ</t></rPh>\
                    <r><t> b</t></r></is></c><c r=\"B6\" s=\"1\"/></row></sheetData>";
        let mut reader = Reader::from_reader(text.as_bytes());
        reader.read_event_into(&mut Vec::new()).unwrap();
        let mut rows = Rows::new(&mut reader, true);
        let first = rows.next().unwrap().unwrap();
        assert_eq!(first.cells[0].literal(&[]).unwrap(), Value::Number(1.));
        assert_eq!(first.cells[1].formula.as_ref().unwrap().text, "A1&\"<\"");
        assert_eq!(first.cells[1].literal(&[]).unwrap(), Value::Text("x & y".into()));
        assert_eq!(first.cells[1].inner, "<f>A1&amp;\"&lt;\"</f><v>x &amp; y</v>");
        let second = rows.next().unwrap().unwrap();
        assert_eq!((second.number, second.attributes.as_str()), (5, " ht=\"20\""));
        let third = rows.next().unwrap().unwrap();
        assert_eq!(third.cells[0].literal(&[]).unwrap(), Value::Text("a b".into()));
        assert!(third.cells[1].is_blank());
        assert!(rows.next().unwrap().is_none());
    }

    #[test]
    fn custom_height_requires_ht() {
        let text = "<sheetData><row r=\"1\" ht=\"20\" customHeight=\"1\"/>\
                    <row r=\"2\" customHeight=\"true\" ht=\"18\"/>\
                    <row r=\"3\" ht=\"20\"/><row r=\"4\" ht=\"20\" customHeight=\"0\"/>\
                    <row r=\"5\" customHeight=\"1\"/></sheetData>";
        let mut reader = Reader::from_reader(text.as_bytes());
        reader.read_event_into(&mut Vec::new()).unwrap();
        let mut rows = Rows::new(&mut reader, false);
        let mut read = Vec::new();
        while let Some(row) = rows.next().unwrap() {
            read.push((row.height, row.custom_height));
        }
        assert_eq!(
            read,
            [
                (Some(20.), true),
                (Some(18.), true),
                (Some(20.), false),
                (Some(20.), false),
                (None, false),
            ]
        );
    }
}
