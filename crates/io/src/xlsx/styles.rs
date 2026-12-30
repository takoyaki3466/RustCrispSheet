//! 書式の一覧（styles.xml）の読み書き。

use std::collections::HashMap;
use std::sync::Arc;

use rust_crisp_sheet_core::condition::{self, Format};
use rust_crisp_sheet_core::style::{
    Border, BorderKind, CellStyle, Color, DEFAULT_FONT, Horizontal, Vertical,
};

use super::adjust::insert_after;
use super::color::{Palette, hex};
use super::xml::{Document, Element, Node};
use crate::error::Result;

/// 前に作った書式を引く鍵。もとの書式の番号・見た目・表示形式。
type Made = (u32, Arc<CellStyle>, Option<Arc<str>>);

pub struct Styles {
    document: Option<Document>,
    pub palette: Palette,
    /// `cellXfs` の番号ごとの表示形式。
    formats: Vec<Option<Arc<str>>>,
    /// `cellXfs` の番号ごとの見た目。
    looks: Vec<Arc<CellStyle>>,
    /// 条件付き書式の見た目。
    conditions: Vec<Format>,
    codes: HashMap<u32, Arc<str>>,
    made: HashMap<Made, u32>,
    /// 前に足した書体・塗り・罫線。種類と書き方から番号を引く。
    parts: HashMap<(&'static str, String), u32>,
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
    pub fn read(text: Option<&str>, theme: Option<&str>) -> Result<Self> {
        let document = text.map(Document::parse).transpose()?;
        let mut palette = Palette::from_theme(theme);
        let mut codes: HashMap<u32, Arc<str>> =
            BUILT_IN.iter().map(|(id, code)| (*id, Arc::from(*code))).collect();
        codes.insert(57, codes[&27].clone());
        codes.insert(58, codes[&28].clone());
        let mut formats = Vec::new();
        let mut looks: Vec<Arc<CellStyle>> = Vec::new();
        let mut conditions = Vec::new();
        if let Some(document) = &document {
            let root = &document.root;
            palette.read_indexed(root);
            for format in root.child("numFmts").into_iter().flat_map(Element::elements) {
                let id = format.attr("numFmtId").and_then(|id| id.parse().ok());
                if let (Some(id), Some(code)) = (id, format.attr("formatCode")) {
                    codes.insert(id, code.as_str().into());
                }
            }
            let source = Looks::new(root, &palette);
            let mut known: HashMap<CellStyle, Arc<CellStyle>> = HashMap::new();
            for style in root.child("cellXfs").into_iter().flat_map(Element::elements) {
                let id = style.attr("numFmtId").and_then(|id| id.parse().ok()).unwrap_or(0);
                let code = codes.get(&id);
                formats.push(code.filter(|code| !code.eq_ignore_ascii_case("general")).cloned());
                let look = source.look(style);
                let look = known.entry(look.clone()).or_insert_with(|| Arc::new(look)).clone();
                looks.push(look);
            }
            let dxfs = root.child("dxfs").into_iter().flat_map(Element::elements);
            conditions = dxfs.map(|dxf| read_condition(dxf, &palette)).collect();
        }
        Ok(Self {
            document,
            palette,
            formats,
            looks,
            conditions,
            codes,
            made: HashMap::new(),
            parts: HashMap::new(),
            changed: false,
        })
    }

    pub fn format(&self, style: u32) -> Option<&Arc<str>> {
        self.formats.get(style as usize)?.as_ref()
    }

    /// 書式の見た目。知らない番号なら、標準の見た目。
    pub fn look(&self, style: u32) -> Arc<CellStyle> {
        self.looks.get(style as usize).or(self.looks.first()).cloned().unwrap_or_default()
    }

    /// 条件付き書式の見た目。
    pub fn condition(&self, index: u32) -> Option<&Format> {
        self.conditions.get(index as usize)
    }

    /// 数字1文字の幅（px）。列の幅は、この何倍かで書いてある。
    pub fn digit_width(&self) -> f32 {
        let look = self.look(0);
        // 日本語の書体の数字は、欧文の書体より少し広い。
        let wide = !look.font_name.is_ascii() || look.font_name.starts_with("Yu Gothic");
        let usual: f32 = if wide { 8. } else { 7. };
        (usual * look.font_size / 11.).round().max(1.)
    }

    /// `base` をもとに、見た目と表示形式を合わせた書式の番号。
    pub fn with(&mut self, base: u32, look: &Arc<CellStyle>, format: Option<&Arc<str>>) -> u32 {
        let old = self.looks.get(base as usize);
        let same_look = old.is_some_and(|old| Arc::ptr_eq(old, look) || old == look);
        if same_look && self.format(base) == format {
            return base;
        }
        let key = (base, look.clone(), format.cloned());
        if let Some(style) = self.made.get(&key) {
            return *style;
        }
        let Some(mut document) = self.document.take() else { return base };
        let root = &mut document.root;
        let list = list_mut(root, "cellXfs");
        let mut new = list
            .elements()
            .nth(base as usize)
            .cloned()
            .unwrap_or_else(|| Element::new(&list.sibling_name("xf")));
        if self.format(base) != format {
            let id = format.map_or(0, |code| self.code_id(root, code));
            new.set_attr("numFmtId", Some(&id.to_string()));
            new.set_attr("applyNumberFormat", Some("1"));
        }
        if !same_look {
            let old = self.looks.get(base as usize).cloned().unwrap_or_default();
            self.change_look(root, &mut new, &old, look);
        }
        let style = self.formats.len() as u32;
        let list = list_mut(root, "cellXfs");
        list.children.push(Node::Element(new));
        list.set_attr("count", Some(&(style + 1).to_string()));
        self.formats.push(format.cloned());
        self.looks.push(look.clone());
        self.document = Some(document);
        self.made.insert(key, style);
        self.changed = true;
        style
    }

    /// 違うところだけを、新しい書体・塗り・罫線・配置にする。
    fn change_look(
        &mut self,
        root: &mut Element,
        style: &mut Element,
        old: &CellStyle,
        new: &CellStyle,
    ) {
        let nth = |root: &Element, list: &str, style: &Element, id: &str| -> Option<Element> {
            let index = style.attr(id).and_then(|id| id.parse().ok()).unwrap_or(0);
            root.child(list)?.elements().nth(index).cloned()
        };
        let font = |style: &CellStyle| CellStyle {
            fill: None,
            borders: CellStyle::default().borders,
            horizontal: Horizontal::General,
            vertical: Vertical::Bottom,
            wrap: false,
            indent: 0,
            ..style.clone()
        };
        if font(old) != font(new) {
            let mut element = nth(root, "fonts", style, "fontId")
                .unwrap_or_else(|| Element::new(&root.sibling_name("font")));
            change_font(&mut element, old, new);
            self.use_part(root, style, ("fonts", "fontId", "applyFont"), element);
        }
        if old.fill != new.fill {
            let element = match new.fill {
                Some(color) => solid_fill(root, color),
                None => {
                    let mut fill = Element::new(&root.sibling_name("fill"));
                    let pattern = Element::new(&root.sibling_name("patternFill"));
                    fill.children.push(Node::Element(pattern.with("patternType", "none")));
                    fill
                }
            };
            self.use_part(root, style, ("fills", "fillId", "applyFill"), element);
        }
        if old.borders != new.borders {
            let mut element = nth(root, "borders", style, "borderId")
                .unwrap_or_else(|| Element::new(&root.sibling_name("border")));
            let sides = [
                ("left", old.borders.left, new.borders.left),
                ("right", old.borders.right, new.borders.right),
                ("top", old.borders.top, new.borders.top),
                ("bottom", old.borders.bottom, new.borders.bottom),
            ];
            for (index, (name, old, new)) in sides.into_iter().enumerate() {
                if old != new || element.child(name).is_none() {
                    set_side(&mut element, name, index, new);
                }
            }
            self.use_part(root, style, ("borders", "borderId", "applyBorder"), element);
        }
        let place =
            |style: &CellStyle| (style.horizontal, style.vertical, style.wrap, style.indent);
        if place(old) != place(new) {
            change_alignment(style, old, new);
            style.set_attr("applyAlignment", Some("1"));
        }
    }

    /// 書体などの一覧に部品を足し、書式から指す。同じものがあれば、それを使う。
    fn use_part(
        &mut self,
        root: &mut Element,
        style: &mut Element,
        (name, id, apply): (&'static str, &str, &str),
        element: Element,
    ) {
        let mut text = String::new();
        element.write(&mut text);
        let list = list_mut(root, name);
        let key = (name, text);
        let index = match self.parts.get(&key) {
            Some(index) => *index,
            None => {
                let written = |element: &Element| {
                    let mut text = String::new();
                    element.write(&mut text);
                    text
                };
                let known = list.elements().position(|old| written(old) == key.1);
                let index = known.unwrap_or_else(|| {
                    list.children.push(Node::Element(element));
                    let count = list.elements().count();
                    list.set_attr("count", Some(&count.to_string()));
                    count - 1
                }) as u32;
                self.parts.insert(key, index);
                index
            }
        };
        style.set_attr(id, Some(&index.to_string()));
        style.set_attr(apply, Some("1"));
    }

    /// 条件付き書式の見た目の番号。なければ足す。
    pub fn condition_id(&mut self, format: &Format) -> Option<u32> {
        if let Some(index) = self.conditions.iter().position(|old| old == format) {
            return Some(index as u32);
        }
        let mut document = self.document.take()?;
        let list = list_mut(&mut document.root, "dxfs");
        let element = write_condition(list, format);
        list.children.push(Node::Element(element));
        self.conditions.push(format.clone());
        let count = self.conditions.len();
        list.set_attr("count", Some(&count.to_string()));
        self.document = Some(document);
        self.changed = true;
        Some(count as u32 - 1)
    }

    /// 番号の表示形式。標準なら `None`。
    pub fn code(&self, id: u32) -> Option<&Arc<str>> {
        self.codes.get(&id).filter(|code| !code.eq_ignore_ascii_case("general"))
    }

    /// 表示形式の番号。なければ一覧に足す。
    pub fn number_id(&mut self, code: &Arc<str>) -> Option<u32> {
        let mut document = self.document.take()?;
        let id = self.code_id(&mut document.root, code);
        self.document = Some(document);
        self.changed = true;
        Some(id)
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

/// 一覧の要素。なければ、決まった順の場所に足す。
fn list_mut<'a>(root: &'a mut Element, name: &str) -> &'a mut Element {
    const ORDER: [&str; 8] =
        ["numFmts", "fonts", "fills", "borders", "cellStyleXfs", "cellXfs", "cellStyles", "dxfs"];
    if root.child(name).is_none() {
        let element = Element::new(&root.sibling_name(name));
        let place = ORDER.iter().position(|known| *known == name).unwrap_or(ORDER.len());
        insert_after(root, element, &ORDER[..place]);
    }
    let index = root
        .children
        .iter()
        .position(|node| matches!(node, Node::Element(element) if element.local() == name));
    match index.and_then(|index| root.children.get_mut(index)) {
        Some(Node::Element(element)) => element,
        _ => unreachable!("上で足した"),
    }
}

/// `cellXfs` の番号から、見た目を組み立てる。
struct Looks {
    fonts: Vec<CellStyle>,
    fills: Vec<Option<Color>>,
    borders: Vec<rust_crisp_sheet_core::style::Borders>,
}

impl Looks {
    fn new(root: &Element, palette: &Palette) -> Self {
        let list = |name: &str| root.child(name).into_iter().flat_map(Element::elements);
        Self {
            fonts: list("fonts").map(|font| read_font(font, palette)).collect(),
            fills: list("fills").map(|fill| read_fill(fill, palette)).collect(),
            borders: list("borders")
                .map(|border| {
                    let side = |names: [&str; 2]| {
                        let side = names.into_iter().find_map(|name| border.child(name));
                        side.map_or(Border::NONE, |side| read_side(side, palette))
                    };
                    rust_crisp_sheet_core::style::Borders {
                        top: side(["top", "top"]),
                        bottom: side(["bottom", "bottom"]),
                        left: side(["left", "start"]),
                        right: side(["right", "end"]),
                    }
                })
                .collect(),
        }
    }

    fn look(&self, style: &Element) -> CellStyle {
        let index = |name| style.attr(name).and_then(|id| id.parse::<usize>().ok()).unwrap_or(0);
        let mut look = self.fonts.get(index("fontId")).cloned().unwrap_or_default();
        look.fill = self.fills.get(index("fillId")).copied().flatten();
        look.borders = self.borders.get(index("borderId")).copied().unwrap_or_default();
        let Some(alignment) = style.child("alignment") else { return look };
        look.horizontal = match alignment.attr("horizontal").as_deref() {
            Some("left" | "justify") => Horizontal::Left,
            Some("center" | "distributed") => Horizontal::Center,
            Some("right") => Horizontal::Right,
            Some("centerContinuous") => Horizontal::CenterAcross,
            _ => Horizontal::General,
        };
        look.vertical = match alignment.attr("vertical").as_deref() {
            Some("top" | "justify") => Vertical::Top,
            Some("center" | "distributed") => Vertical::Center,
            _ => Vertical::Bottom,
        };
        look.wrap = is_on(alignment.attr("wrapText").as_deref());
        let indent = alignment.attr("indent").and_then(|n| n.parse().ok());
        look.indent = indent.unwrap_or(0u8).min(250);
        look
    }
}

fn is_on(value: Option<&str>) -> bool {
    matches!(value, Some("1" | "true"))
}

/// 太字などの、あるかないかで表す要素。
fn switch(parent: &Element, name: &str) -> Option<bool> {
    let element = parent.child(name)?;
    let value = element.attr("val");
    Some(!matches!(value.as_deref(), Some("0" | "false" | "none")))
}

/// 文字の色。黒と自動は同じに扱い、暗い画面でも読めるようにする。
fn text_color(parent: &Element, palette: &Palette) -> Option<Color> {
    palette.read(parent.child("color")?).filter(|color| *color != Color::BLACK)
}

fn read_font(font: &Element, palette: &Palette) -> CellStyle {
    let value = |name: &str| font.child(name).and_then(|element| element.attr("val"));
    let size = value("sz").and_then(|size| size.parse::<f32>().ok()).unwrap_or(11.);
    CellStyle {
        font_name: value("name")
            .filter(|name| !name.is_empty())
            .as_deref()
            .map_or_else(|| Arc::from(DEFAULT_FONT), Arc::from),
        font_size: if size.is_finite() { size.clamp(1., 409.) } else { 11. },
        bold: switch(font, "b").unwrap_or(false),
        italic: switch(font, "i").unwrap_or(false),
        underline: switch(font, "u").unwrap_or(false),
        strikethrough: switch(font, "strike").unwrap_or(false),
        text_color: text_color(font, palette),
        ..CellStyle::default()
    }
}

/// 塗りの色。模様は前の色と後ろの色を混ぜ、グラデーションは初めの色で見せる。
fn read_fill(fill: &Element, palette: &Palette) -> Option<Color> {
    if let Some(gradient) = fill.child("gradientFill") {
        return palette.read(gradient.child("stop")?.child("color")?);
    }
    let pattern = fill.child("patternFill")?;
    let color = |name: &str| pattern.child(name).and_then(|color| palette.read(color));
    let share = match pattern.attr("patternType").as_deref() {
        None | Some("none") => return None,
        Some("solid") => return Some(color("fgColor").unwrap_or(Color::BLACK)),
        Some("gray125") => 0.125,
        Some("gray0625") => 0.0625,
        Some("darkGray") => 0.75,
        Some("mediumGray") => 0.5,
        Some(_) => 0.25,
    };
    let (front, back) =
        (color("fgColor").unwrap_or(Color::BLACK), color("bgColor").unwrap_or(Color::WHITE));
    let mix = |a: u8, b: u8| (f64::from(a) * share + f64::from(b) * (1. - share)).round() as u8;
    Some(Color::new(mix(front.r, back.r), mix(front.g, back.g), mix(front.b, back.b)))
}

fn read_side(side: &Element, palette: &Palette) -> Border {
    let kind = match side.attr("style").as_deref() {
        None | Some("none") => return Border::NONE,
        Some("medium") => BorderKind::Medium,
        Some("thick") => BorderKind::Thick,
        Some("double") => BorderKind::Double,
        Some("dotted" | "hair") => BorderKind::Dotted,
        Some("dashed" | "mediumDashed") => BorderKind::Dashed,
        Some(style) if style.to_ascii_lowercase().contains("dash") => BorderKind::Dashed,
        Some(_) => BorderKind::Thin,
    };
    let color = side.child("color").and_then(|color| palette.read(color));
    Border::new(kind, color.filter(|color| *color != Color::BLACK))
}

fn set_side(border: &mut Element, name: &str, index: usize, side: Border) {
    let mut element = Element::new(&border.sibling_name(name));
    let style = match side.kind {
        BorderKind::None => None,
        BorderKind::Thin => Some("thin"),
        BorderKind::Medium => Some("medium"),
        BorderKind::Thick => Some("thick"),
        BorderKind::Dashed => Some("dashed"),
        BorderKind::Dotted => Some("dotted"),
        BorderKind::Double => Some("double"),
    };
    if let Some(style) = style {
        element.set_attr("style", Some(style));
        let mut color = Element::new(&border.sibling_name("color"));
        match side.color {
            Some(rgb) => color.set_attr("rgb", Some(&hex(rgb))),
            None => color.set_attr("auto", Some("1")),
        }
        element.children.push(Node::Element(color));
    }
    match border.child_mut(name) {
        Some(old) => *old = element,
        None => {
            const ORDER: [&str; 6] = ["start", "end", "left", "right", "top", "bottom"];
            insert_after(border, element, &ORDER[..index + 2]);
        }
    }
}

fn change_font(font: &mut Element, old: &CellStyle, new: &CellStyle) {
    let mut set = |name: &str, attributes: Option<(&str, String)>, keep: bool| {
        font.retain(|child| child.local() != name);
        if keep {
            let mut element = Element::new(&font.sibling_name(name));
            if let Some((key, value)) = attributes {
                element.set_attr(key, Some(&value));
            }
            font.children.push(Node::Element(element));
        }
    };
    if old.bold != new.bold {
        set("b", None, new.bold);
    }
    if old.italic != new.italic {
        set("i", None, new.italic);
    }
    if old.underline != new.underline {
        set("u", None, new.underline);
    }
    if old.strikethrough != new.strikethrough {
        set("strike", None, new.strikethrough);
    }
    if old.font_size != new.font_size {
        set("sz", Some(("val", new.font_size.to_string())), true);
    }
    if old.text_color != new.text_color {
        set("color", new.text_color.map(|color| ("rgb", hex(color))), new.text_color.is_some());
    }
    if old.font_name != new.font_name {
        set("name", Some(("val", new.font_name.to_string())), true);
        // 前の書体の種類やテーマとのつながりが残ると、名前どおりに見えない。
        for gone in ["family", "charset", "scheme"] {
            set(gone, None, false);
        }
    }
    // Excel が書く順に並べる。
    const ORDER: [&str; 15] = [
        "b",
        "i",
        "strike",
        "condense",
        "extend",
        "outline",
        "shadow",
        "u",
        "vertAlign",
        "sz",
        "color",
        "name",
        "family",
        "charset",
        "scheme",
    ];
    font.children.sort_by_key(|node| match node {
        Node::Element(element) => ORDER.iter().position(|name| *name == element.local()),
        Node::Raw(_) => None,
    });
}

fn change_alignment(style: &mut Element, old: &CellStyle, new: &CellStyle) {
    if style.child("alignment").is_none() {
        let element = Element::new(&style.sibling_name("alignment"));
        style.children.insert(0, Node::Element(element));
    }
    let Some(alignment) = style.child_mut("alignment") else { return };
    if old.horizontal != new.horizontal {
        let name = match new.horizontal {
            Horizontal::General => None,
            Horizontal::Left => Some("left"),
            Horizontal::Center => Some("center"),
            Horizontal::Right => Some("right"),
            Horizontal::CenterAcross => Some("centerContinuous"),
        };
        alignment.set_attr("horizontal", name);
    }
    if old.vertical != new.vertical {
        let name = match new.vertical {
            Vertical::Top => Some("top"),
            Vertical::Center => Some("center"),
            Vertical::Bottom => None,
        };
        alignment.set_attr("vertical", name);
    }
    if old.wrap != new.wrap {
        alignment.set_attr("wrapText", new.wrap.then_some("1"));
    }
    if old.indent != new.indent {
        let indent = (new.indent > 0).then(|| new.indent.to_string());
        alignment.set_attr("indent", indent.as_deref());
    }
}

fn solid_fill(near: &Element, color: Color) -> Element {
    let name = |name: &str| near.sibling_name(name);
    let mut pattern = Element::new(&name("patternFill")).with("patternType", "solid");
    let front = Element::new(&name("fgColor")).with("rgb", &hex(color));
    let back = Element::new(&name("bgColor")).with("indexed", "64");
    pattern.children.extend([Node::Element(front), Node::Element(back)]);
    let mut fill = Element::new(&name("fill"));
    fill.children.push(Node::Element(pattern));
    fill
}

/// 条件付き書式の色は、別の型で持っている。
pub fn to_condition(color: Color) -> condition::Color {
    condition::Color::new(color.r, color.g, color.b)
}

pub fn from_condition(color: condition::Color) -> Color {
    Color::new(color.r, color.g, color.b)
}

fn read_condition(dxf: &Element, palette: &Palette) -> Format {
    let font = dxf.child("font");
    let on = |name: &str| font.and_then(|font| switch(font, name));
    // 条件付き書式の塗りは、後ろの色（bgColor）に書く決まり。
    let fill = dxf.child("fill").and_then(|fill| fill.child("patternFill")).and_then(|pattern| {
        let solid = !matches!(pattern.attr("patternType").as_deref(), Some("none"));
        let color = pattern.child("bgColor").or_else(|| pattern.child("fgColor"))?;
        palette.read(color).filter(|_| solid)
    });
    let text = font.and_then(|font| palette.read(font.child("color")?));
    Format {
        text: text.map(to_condition),
        fill: fill.map(to_condition),
        bold: on("b"),
        italic: on("i"),
        underline: on("u"),
        strike: on("strike"),
    }
}

fn write_condition(list: &Element, format: &Format) -> Element {
    let name = |name: &str| list.sibling_name(name);
    let mut dxf = Element::new(&name("dxf"));
    let mut font = Element::new(&name("font"));
    for (tag, on) in [
        ("b", format.bold),
        ("i", format.italic),
        ("strike", format.strike),
        ("u", format.underline),
    ] {
        if let Some(on) = on {
            let off = if tag == "u" { "none" } else { "0" };
            let element = Element::new(&name(tag));
            font.children.push(Node::Element(if on { element } else { element.with("val", off) }));
        }
    }
    if let Some(color) = format.text {
        let color = Element::new(&name("color")).with("rgb", &hex(from_condition(color)));
        font.children.push(Node::Element(color));
    }
    if font.has_elements() {
        dxf.children.push(Node::Element(font));
    }
    if let Some(color) = format.fill {
        let mut pattern = Element::new(&name("patternFill"));
        let color = Element::new(&name("bgColor")).with("rgb", &hex(from_condition(color)));
        pattern.children.push(Node::Element(color));
        let mut fill = Element::new(&name("fill"));
        fill.children.push(Node::Element(pattern));
        dxf.children.push(Node::Element(fill));
    }
    dxf
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "<styleSheet><fonts><font><sz val=\"11\"/><name val=\"Arial\"/></font>\
        <font><b/><sz val=\"9\"/><color theme=\"4\"/><name val=\"Arial\"/>\
        <scheme val=\"minor\"/></font></fonts>\
        <fills><fill/><fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFFFFF00\"/>\
        </patternFill></fill></fills>\
        <borders><border/><border><left/><top style=\"hair\"/></border></borders>\
        <cellXfs count=\"2\"><xf numFmtId=\"0\"/><xf numFmtId=\"14\" fontId=\"1\" fillId=\"1\" \
        borderId=\"1\"><alignment horizontal=\"center\" textRotation=\"90\"/></xf></cellXfs>\
        </styleSheet>";

    #[test]
    fn looks_are_read() {
        let styles = Styles::read(Some(TEXT), None).unwrap();
        let look = styles.look(1);
        assert_eq!(look.font_name.as_ref(), "Arial");
        assert!(look.bold && look.font_size == 9.);
        assert_eq!(look.text_color, Some(Color::new(0x44, 0x72, 0xC4)));
        assert_eq!(look.fill, Some(Color::new(255, 255, 0)));
        assert_eq!(look.borders.top.kind, BorderKind::Dotted);
        assert_eq!(look.horizontal, Horizontal::Center);
        assert_eq!(styles.digit_width(), 7.);
    }

    #[test]
    fn new_looks_keep_what_the_app_does_not_know() {
        let mut styles = Styles::read(Some(TEXT), None).unwrap();
        let date = styles.format(1).cloned();
        let same = styles.look(1);
        assert_eq!(styles.with(1, &same, date.as_ref()), 1);
        let look = Arc::new(CellStyle {
            bold: false,
            italic: true,
            fill: None,
            wrap: true,
            borders: rust_crisp_sheet_core::style::Borders {
                bottom: Border::new(BorderKind::Thick, Some(Color::new(1, 2, 3))),
                ..same.borders
            },
            ..(*same).clone()
        });
        let id = styles.with(1, &look, date.as_ref());
        assert_eq!(id, 2);
        assert_eq!(styles.with(1, &look, date.as_ref()), 2);
        let written = styles.finish().unwrap();
        assert!(written.contains("textRotation=\"90\" wrapText=\"1\""), "{written}");
        assert!(written.contains("<i/><sz val=\"9\"/><color theme=\"4\"/>"), "{written}");
        assert!(written.contains("<top style=\"hair\"/>"), "{written}");
        let again = Styles::read(Some(&written), None).unwrap();
        assert_eq!(*again.look(2), *look);
        assert_eq!(again.format(2), date.as_ref());
    }

    #[test]
    fn new_formats_keep_the_rest_of_the_style() {
        let text = "<styleSheet><fonts/><cellXfs count=\"2\"><xf numFmtId=\"0\"/>\
                    <xf numFmtId=\"14\" fontId=\"3\"><alignment/></xf></cellXfs></styleSheet>";
        let mut styles = Styles::read(Some(text), None).unwrap();
        let look = styles.look(1);
        assert_eq!(styles.format(0), None);
        assert_eq!(styles.format(1).unwrap().as_ref(), "yyyy/m/d");
        let percent = Arc::from("0%");
        let custom = Arc::from("0\"個\"");
        assert_eq!(styles.with(1, &look, Some(&Arc::from("yyyy/m/d"))), 1);
        assert_eq!(styles.with(1, &look, Some(&percent)), 2);
        assert_eq!(styles.with(1, &look, Some(&custom)), 3);
        assert_eq!(styles.with(1, &look, Some(&custom)), 3);
        assert_eq!(styles.with(1, &look, None), 4);
        let written = styles.finish().unwrap();
        assert!(
            written
                .contains("<xf numFmtId=\"9\" fontId=\"3\" applyNumberFormat=\"1\"><alignment/>")
        );
        assert!(written.contains("numFmtId=\"164\" formatCode=\"0&quot;個&quot;\""));
        let again = Styles::read(Some(&written), None).unwrap();
        assert_eq!(again.format(3), Some(&custom));
    }

    #[test]
    fn condition_looks_are_shared() {
        let mut styles = Styles::read(Some(TEXT), None).unwrap();
        let format = Format {
            text: Some(condition::Color::new(200, 0, 0)),
            fill: Some(condition::Color::new(255, 230, 230)),
            bold: Some(true),
            underline: Some(false),
            ..Format::default()
        };
        assert_eq!(styles.condition_id(&format), Some(0));
        assert_eq!(styles.condition_id(&format), Some(0));
        let written = styles.finish().unwrap();
        let again = Styles::read(Some(&written), None).unwrap();
        assert_eq!(again.condition(0), Some(&format));
    }
}
