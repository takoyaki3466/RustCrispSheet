//! 書式の一覧（styles.xml）のうち、表示形式の読み書き。

use std::collections::HashMap;
use std::sync::Arc;

use super::xml::{Document, Element, Node};
use crate::error::Result;

pub struct Styles {
    document: Option<Document>,
    /// `cellXfs` の番号ごとの表示形式。
    formats: Vec<Option<Arc<str>>>,
    codes: HashMap<u32, Arc<str>>,
    /// 前に作った書式。もとの書式の番号と表示形式から引く。
    made: HashMap<(u32, Option<Arc<str>>), u32>,
    changed: bool,
}

/// 番号だけで表される、決まった表示形式（日本語版の Excel のもの）。
const BUILT_IN: [(u32, &str); 52] = [
    (1, "0"),
    (2, "0.00"),
    (3, "#,##0"),
    (4, "#,##0.00"),
    (5, "\"¥\"#,##0;\"¥\"\\-#,##0"),
    (6, "\"¥\"#,##0;[Red]\"¥\"\\-#,##0"),
    (7, "\"¥\"#,##0.00;\"¥\"\\-#,##0.00"),
    (8, "\"¥\"#,##0.00;[Red]\"¥\"\\-#,##0.00"),
    (9, "0%"),
    (10, "0.00%"),
    (11, "0.00E+00"),
    (12, "# ?/?"),
    (13, "# ??/??"),
    (14, "yyyy/m/d"),
    (15, "d-mmm-yy"),
    (16, "d-mmm"),
    (17, "mmm-yy"),
    (18, "h:mm AM/PM"),
    (19, "h:mm:ss AM/PM"),
    (20, "h:mm"),
    (21, "h:mm:ss"),
    (22, "yyyy/m/d h:mm"),
    (27, "[$-411]ge.m.d"),
    (28, "[$-411]ggge\"年\"m\"月\"d\"日\""),
    (29, "[$-411]ggge\"年\"m\"月\"d\"日\""),
    (30, "m/d/yy"),
    (31, "yyyy\"年\"m\"月\"d\"日\""),
    (32, "h\"時\"mm\"分\""),
    (33, "h\"時\"mm\"分\"ss\"秒\""),
    (34, "yyyy\"年\"m\"月\""),
    (35, "m\"月\"d\"日\""),
    (36, "[$-411]ge.m.d"),
    (37, "#,##0;\\-#,##0"),
    (38, "#,##0;[Red]\\-#,##0"),
    (39, "#,##0.00;\\-#,##0.00"),
    (40, "#,##0.00;[Red]\\-#,##0.00"),
    (41, "_ * #,##0_ ;_ * \\-#,##0_ ;_ * \"-\"_ ;_ @_ "),
    (42, "_ \"¥\"* #,##0_ ;_ \"¥\"* \\-#,##0_ ;_ \"¥\"* \"-\"_ ;_ @_ "),
    (43, "_ * #,##0.00_ ;_ * \\-#,##0.00_ ;_ * \"-\"??_ ;_ @_ "),
    (44, "_ \"¥\"* #,##0.00_ ;_ \"¥\"* \\-#,##0.00_ ;_ \"¥\"* \"-\"??_ ;_ @_ "),
    (45, "mm:ss"),
    (46, "[h]:mm:ss"),
    (47, "mm:ss.0"),
    (48, "##0.0E+0"),
    (49, "@"),
    (50, "[$-411]ge.m.d"),
    (51, "[$-411]ggge\"年\"m\"月\"d\"日\""),
    (52, "yyyy\"年\"m\"月\""),
    (53, "m\"月\"d\"日\""),
    (54, "[$-411]ggge\"年\"m\"月\"d\"日\""),
    (55, "yyyy\"年\"m\"月\""),
    (56, "m\"月\"d\"日\""),
];

/// 新しい書式に番号だけで書いてよいもの。どの言語の Excel でも同じ意味になる。
const SAFE: [u32; 14] = [1, 2, 3, 4, 9, 10, 11, 12, 13, 20, 21, 45, 46, 49];

impl Styles {
    pub fn read(text: Option<&str>) -> Result<Self> {
        let document = text.map(Document::parse).transpose()?;
        let mut codes: HashMap<u32, Arc<str>> =
            BUILT_IN.iter().map(|(id, code)| (*id, Arc::from(*code))).collect();
        codes.insert(57, codes[&27].clone());
        codes.insert(58, codes[&28].clone());
        let mut formats = Vec::new();
        if let Some(document) = &document {
            for format in document.root.child("numFmts").into_iter().flat_map(Element::elements) {
                let id = format.attr("numFmtId").and_then(|id| id.parse().ok());
                if let (Some(id), Some(code)) = (id, format.attr("formatCode")) {
                    codes.insert(id, code.as_str().into());
                }
            }
            for style in document.root.child("cellXfs").into_iter().flat_map(Element::elements) {
                let id = style.attr("numFmtId").and_then(|id| id.parse().ok()).unwrap_or(0);
                let code = codes.get(&id);
                formats.push(code.filter(|code| !code.eq_ignore_ascii_case("general")).cloned());
            }
        }
        Ok(Self { document, formats, codes, made: HashMap::new(), changed: false })
    }

    pub fn format(&self, style: u32) -> Option<&Arc<str>> {
        self.formats.get(style as usize)?.as_ref()
    }

    /// `base` の書式の、表示形式だけを変えた書式の番号。
    pub fn with_format(&mut self, base: u32, format: Option<&Arc<str>>) -> u32 {
        if self.format(base) == format {
            return base;
        }
        let key = (base, format.cloned());
        if let Some(style) = self.made.get(&key) {
            return *style;
        }
        let Some(mut document) = self.document.take() else { return base };
        let id = match format {
            None => 0,
            Some(code) => self.code_id(&mut document.root, code),
        };
        let mut style = base;
        if let Some(list) = document.root.child_mut("cellXfs") {
            let mut new = list
                .elements()
                .nth(base as usize)
                .cloned()
                .unwrap_or_else(|| Element::new(&list.sibling_name("xf")));
            new.set_attr("numFmtId", Some(&id.to_string()));
            new.set_attr("applyNumberFormat", Some("1"));
            style = self.formats.len() as u32;
            list.children.push(Node::Element(new));
            list.set_attr("count", Some(&(style + 1).to_string()));
            self.formats.push(format.cloned());
        }
        self.document = Some(document);
        self.made.insert(key, style);
        self.changed = true;
        style
    }

    fn code_id(&mut self, root: &mut Element, code: &Arc<str>) -> u32 {
        let known = self.codes.iter().filter(|(id, known)| {
            (**id >= 164 || SAFE.contains(id)) && known.as_ref() == code.as_ref()
        });
        if let Some(id) = known.map(|(id, _)| *id).min() {
            return id;
        }
        let id = self.codes.keys().max().map_or(164, |id| (id + 1).max(164));
        if root.child("numFmts").is_none() {
            // 一覧は、いつも先頭に置く決まり。
            let list = Element::new(&root.sibling_name("numFmts"));
            root.children.insert(0, Node::Element(list));
        }
        if let Some(list) = root.child_mut("numFmts") {
            let format = Element::new(&list.sibling_name("numFmt"))
                .with("numFmtId", &id.to_string())
                .with("formatCode", code);
            list.children.push(Node::Element(format));
            let count = list.elements().count().to_string();
            list.set_attr("count", Some(&count));
        }
        self.codes.insert(id, code.clone());
        id
    }

    /// 変えたときだけ、新しい内容を返す。
    pub fn finish(self) -> Option<String> {
        self.document.filter(|_| self.changed).map(|document| document.write())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_formats_keep_the_rest_of_the_style() {
        let text = "<styleSheet><fonts/><cellXfs count=\"2\"><xf numFmtId=\"0\"/>\
                    <xf numFmtId=\"14\" fontId=\"3\"><alignment/></xf></cellXfs></styleSheet>";
        let mut styles = Styles::read(Some(text)).unwrap();
        assert_eq!(styles.format(0), None);
        assert_eq!(styles.format(1).unwrap().as_ref(), "yyyy/m/d");
        let percent = Arc::from("0%");
        let custom = Arc::from("0\"個\"");
        assert_eq!(styles.with_format(1, Some(&Arc::from("yyyy/m/d"))), 1);
        assert_eq!(styles.with_format(1, Some(&percent)), 2);
        assert_eq!(styles.with_format(1, Some(&custom)), 3);
        assert_eq!(styles.with_format(1, Some(&custom)), 3);
        assert_eq!(styles.with_format(1, None), 4);
        let written = styles.finish().unwrap();
        assert!(
            written
                .contains("<xf numFmtId=\"9\" fontId=\"3\" applyNumberFormat=\"1\"><alignment/>")
        );
        assert!(written.contains("numFmtId=\"164\" formatCode=\"0&quot;個&quot;\""));
        let again = Styles::read(Some(&written)).unwrap();
        assert_eq!(again.format(3), Some(&custom));
    }
}
