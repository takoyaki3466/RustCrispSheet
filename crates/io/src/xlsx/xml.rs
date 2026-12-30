//! 小さな XML の木。変えない部分は、元の書き方のまま書き戻す。

use std::io::BufRead;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::error::{Error, Result};

/// 入れ子の深さの上限。悪意のあるファイルで、処理が落ちないようにする。
pub const MAX_DEPTH: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Element(Element),
    /// 文字・コメントなど。書いてあるとおりに持つ。
    Raw(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// `<` と `>` の間の文字。
    tag: String,
    name_length: usize,
    pub children: Vec<Node>,
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn unescape(text: &str) -> String {
    quick_xml::escape::unescape(text).map_or_else(|_| text.to_owned(), |text| text.into_owned())
}

pub fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// 属性を1つ読む。名前は、書いてあるとおり（接頭辞を含む）に比べる。
pub fn attribute(start: &BytesStart, name: &str) -> Option<String> {
    start
        .attributes()
        .with_checks(false)
        .flatten()
        .find(|attribute| attribute.key.as_ref() == name)
        .map(|attribute| unescape(&attribute.value))
}

impl Element {
    pub fn new(name: &str) -> Self {
        Self { tag: name.to_owned(), name_length: name.len(), children: Vec::new() }
    }

    /// `attributes` は、先頭の空白を含む、書いてあるとおりの属性。
    pub fn with_attributes(name: &str, attributes: &str) -> Self {
        Self { tag: format!("{name}{attributes}"), name_length: name.len(), children: Vec::new() }
    }

    /// 中身のない要素。
    pub fn from_empty(start: &BytesStart) -> Self {
        Self::from_start(start)
    }

    fn from_start(start: &BytesStart) -> Self {
        let name = start.name().as_ref().to_owned();
        let tag = format!("{name}{}", start.attributes_raw());
        Self { name_length: name.len(), tag, children: Vec::new() }
    }

    pub fn name(&self) -> &str {
        &self.tag[..self.name_length]
    }

    pub fn local(&self) -> &str {
        local(self.name())
    }

    /// 自分と同じ接頭辞を付けた名前。
    pub fn sibling_name(&self, local: &str) -> String {
        match self.name().rsplit_once(':') {
            Some((prefix, _)) => format!("{prefix}:{local}"),
            None => local.to_owned(),
        }
    }

    pub fn start(&self) -> BytesStart<'_> {
        BytesStart::from_content(self.tag.as_str(), self.name_length)
    }

    pub fn attr(&self, name: &str) -> Option<String> {
        attribute(&self.start(), name)
    }

    /// 接頭辞を除いた名前で属性を探す（`r:id` など、接頭辞がファイルによって違うもの）。
    pub fn attr_local(&self, prefixed: bool, name: &str) -> Option<String> {
        self.start()
            .attributes()
            .with_checks(false)
            .flatten()
            .find(|a| a.key.as_ref().contains(':') == prefixed && local(a.key.as_ref()) == name)
            .map(|attribute| unescape(&attribute.value))
    }

    /// 属性を変える。`None` なら消す。ほかの属性は、書いてあるとおりに残す。
    pub fn set_attr(&mut self, name: &str, value: Option<&str>) {
        let start = self.start();
        let mut tag = start.name().as_ref().to_owned();
        let mut found = false;
        for attribute in start.attributes().with_checks(false).flatten() {
            let key = attribute.key.as_ref();
            if key == name {
                found = true;
                if let Some(value) = value {
                    tag.push_str(&format!(" {key}=\"{}\"", escape(value)));
                }
            } else {
                let quote = if attribute.value.contains('"') { '\'' } else { '"' };
                tag.push_str(&format!(" {key}={quote}{}{quote}", attribute.value));
            }
        }
        if let (false, Some(value)) = (found, value) {
            tag.push_str(&format!(" {name}=\"{}\"", escape(value)));
        }
        self.tag = tag;
    }

    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.set_attr(name, Some(value));
        self
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            Node::Raw(_) => None,
        })
    }

    pub fn elements_mut(&mut self) -> impl Iterator<Item = &mut Element> {
        self.children.iter_mut().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            Node::Raw(_) => None,
        })
    }

    pub fn child(&self, local: &str) -> Option<&Element> {
        self.elements().find(|element| element.local() == local)
    }

    pub fn child_mut(&mut self, local: &str) -> Option<&mut Element> {
        self.elements_mut().find(|element| element.local() == local)
    }

    /// `keep` が `false` を返した子の要素を消す。
    pub fn retain(&mut self, mut keep: impl FnMut(&mut Element) -> bool) {
        self.children.retain_mut(|node| match node {
            Node::Element(element) => keep(element),
            Node::Raw(_) => true,
        });
    }

    pub fn has_elements(&self) -> bool {
        self.elements().next().is_some()
    }

    /// 直下の文字。
    pub fn text(&self) -> String {
        let raw: String = self
            .children
            .iter()
            .filter_map(|node| match node {
                Node::Raw(raw) if !raw.starts_with('<') => Some(unescape(raw)),
                Node::Raw(raw) => raw
                    .strip_prefix("<![CDATA[")
                    .and_then(|raw| raw.strip_suffix("]]>"))
                    .map(str::to_owned),
                Node::Element(_) => None,
            })
            .collect();
        raw
    }

    pub fn set_text(&mut self, text: &str) {
        let escaped = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        self.children = vec![Node::Raw(escaped)];
    }

    pub fn write(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.tag);
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        self.children.iter().for_each(|child| child.write(out));
        out.push_str("</");
        out.push_str(self.name());
        out.push('>');
    }

    /// 始まりのタグを読んだ後の、終わりまでを読む。
    pub fn read<R: BufRead>(reader: &mut Reader<R>, start: &BytesStart) -> Result<Self> {
        let mut open = vec![Self::from_start(start)];
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_event_into(&mut buffer)? {
                Event::Start(start) => {
                    if open.len() >= MAX_DEPTH {
                        return Err(Error::Damaged("要素の入れ子が深すぎます".into()));
                    }
                    open.push(Self::from_start(&start));
                }
                Event::End(_) => {
                    let Some(done) = open.pop() else { return Err(damaged()) };
                    match open.last_mut() {
                        Some(parent) => parent.children.push(Node::Element(done)),
                        None => return Ok(done),
                    }
                }
                Event::Empty(start) => {
                    if let Some(parent) = open.last_mut() {
                        parent.children.push(Node::Element(Self::from_start(&start)));
                    }
                }
                Event::Eof => return Err(damaged()),
                other => {
                    if let (Some(parent), Some(raw)) = (open.last_mut(), raw(&other)) {
                        match parent.children.last_mut() {
                            Some(Node::Raw(last))
                                if !last.starts_with('<') && !raw.starts_with('<') =>
                            {
                                last.push_str(&raw);
                            }
                            _ => parent.children.push(Node::Raw(raw)),
                        }
                    }
                }
            }
        }
    }
}

fn damaged() -> Error {
    Error::Damaged("XML が途中で終わっています".into())
}

impl Node {
    pub fn write(&self, out: &mut String) {
        match self {
            Node::Element(element) => element.write(out),
            Node::Raw(raw) => out.push_str(raw),
        }
    }
}

/// 要素以外の出来事を、書いてあるとおりの文字にする。
pub fn raw(event: &Event) -> Option<String> {
    Some(match event {
        Event::Text(text) => text.to_string(),
        Event::GeneralRef(name) => format!("&{};", &**name),
        Event::CData(text) => format!("<![CDATA[{}]]>", &**text),
        Event::Comment(text) => format!("<!--{}-->", &**text),
        Event::PI(text) => format!("<?{}?>", &**text),
        Event::Decl(text) => format!("<?{}?>", &**text),
        // 外部の定義は読まないし、書き戻しもしない。
        Event::DocType(_) => return None,
        _ => return None,
    })
}

/// 1つの根を持つ文書。
#[derive(Clone, Debug)]
pub struct Document {
    before: String,
    pub root: Element,
}

impl Document {
    pub fn parse(text: &str) -> Result<Self> {
        let mut reader = Reader::from_reader(text.as_bytes());
        let mut before = String::new();
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_event_into(&mut buffer)? {
                Event::Start(start) => {
                    let root = Element::read(&mut reader, &start)?;
                    return Ok(Self { before, root });
                }
                Event::Empty(start) => {
                    return Ok(Self { before, root: Element::from_start(&start) });
                }
                Event::Eof => return Err(damaged()),
                other => before.extend(raw(&other)),
            }
        }
    }

    pub fn write(&self) -> String {
        let mut out = self.before.clone();
        self.root.write(&mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_xml_comes_back() {
        let text = "<?xml version=\"1.0\"?>\n<a:b x='1' y=\"&lt;\">t &amp; <c/><!-- n --><![CDATA[<]]></a:b>";
        let mut document = Document::parse(text).unwrap();
        assert_eq!(document.write(), text);
        assert_eq!(document.root.text(), "t & <");
        assert_eq!(document.root.attr("y").as_deref(), Some("<"));
        document.root.set_attr("x", Some("a\"b"));
        document.root.set_attr("y", None);
        assert!(document.write().contains("<a:b x=\"a&quot;b\">"));
    }

    #[test]
    fn broken_or_deep_xml_is_refused() {
        assert!(Document::parse("<a><b></b>").is_err());
        assert!(Document::parse("").is_err());
        assert!(Document::parse(&"<a>".repeat(100_000)).is_err());
    }
}
