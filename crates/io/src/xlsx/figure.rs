//! 図の部品の中の、画像と図形（Q5）。知らない要素と属性は、そのまま残す。

use std::sync::Arc;

use rust_crisp_sheet_core::figure::{Body, Figure, Picture, PictureKind, Shape, ShapeKind};
use rust_crisp_sheet_core::style::Color;

use super::chart::{DRAWING, Grid, RELATION, SHEET_DRAWING, read_anchor, same_place, write_anchor};
use super::color::{Palette, to_number};
use super::xml::{Document, Element, Node};

/// 1ポイントの長さ（EMU）。
const POINT: f32 = 12_700.;

/// `spPr` の中の順。
const SHAPE_ORDER: [&str; 10] = [
    "xfrm",
    "custGeom",
    "prstGeom",
    "noFill",
    "solidFill",
    "gradFill",
    "blipFill",
    "pattFill",
    "grpFill",
    "ln",
];
const FILLS: [&str; 6] = ["noFill", "solidFill", "gradFill", "blipFill", "pattFill", "grpFill"];

/// ファイルで見つけた、アプリが直せる図。
#[derive(Clone, Debug)]
pub struct FigurePart {
    pub sheet: usize,
    /// 図の部品の中で、何番目の要素か。
    pub anchor: usize,
    /// 画像の中身へのつながり。
    pub relation: Option<String>,
    pub picture: Option<Picture>,
}

fn body(anchor: &Element) -> Option<&Element> {
    anchor.elements().find(|element| matches!(element.local(), "pic" | "sp" | "cxnSp"))
}

fn body_mut(anchor: &mut Element) -> Option<&mut Element> {
    anchor.elements_mut().find(|element| matches!(element.local(), "pic" | "sp" | "cxnSp"))
}

/// 名前のある要素（`cNvPr`）の入った要素。
fn names(body: &Element) -> Option<&Element> {
    body.elements().find(|element| element.child("cNvPr").is_some())
}

fn is_on(element: &Element, name: &str) -> bool {
    element.attr(name).is_some_and(|value| value == "1" || value == "true")
}

/// 画像の中身への、つながりの番号。
pub fn picture_relation(anchor: &Element) -> Option<String> {
    let blip = anchor.child("pic")?.child("blipFill")?.child("blip")?;
    blip.attr_local(true, "embed")
}

/// 直せない画像や図形があるか。
pub fn is_unknown(anchor: &Element) -> bool {
    fn any(element: &Element) -> bool {
        matches!(element.local(), "pic" | "sp" | "cxnSp" | "grpSp" | "contentPart")
            || element.elements().any(any)
    }
    any(anchor)
}

/// 画像か図形を読む。直せない形なら `None`。`picture` は、つながりの先の画像。
pub fn read_figure(
    anchor: &Element,
    index: usize,
    picture: Option<&Picture>,
    grid: &Grid,
    palette: &Palette,
) -> Option<Figure> {
    let body = body(anchor)?;
    let names = names(body)?.child("cNvPr")?;
    if is_on(names, "hidden") {
        return None;
    }
    let look = body.child("spPr")?;
    let turned = look.child("xfrm").and_then(|xfrm| xfrm.attr("rot"));
    if turned.is_some_and(|angle| angle.trim() != "0") {
        return None;
    }
    let made = if body.local() == "pic" {
        let mut picture = picture?.clone();
        if let Some(source) = body.child("blipFill")?.child("srcRect") {
            let part = |name: &str| {
                let part = source.attr(name).and_then(|n| n.parse::<f32>().ok()).unwrap_or(0.);
                (part / 100_000.).clamp(0., 0.99)
            };
            picture.crop = [part("l"), part("t"), part("r"), part("b")];
        }
        Body::Picture(picture)
    } else {
        Body::Shape(read_shape(body, look, palette)?)
    };
    Some(Figure {
        id: index as u32 + 1,
        name: names.attr("name").unwrap_or_default(),
        placement: read_anchor(anchor, grid)?,
        body: made,
        origin: Some(index),
    })
}

fn read_shape(body: &Element, look: &Element, palette: &Palette) -> Option<Shape> {
    let geometry = look.child("prstGeom")?.attr("prst")?;
    let line = look.child("ln");
    let has_end = |name| {
        let end = line.and_then(|line| line.child(name)).and_then(|end| end.attr("type"));
        end.is_some_and(|kind| kind != "none")
    };
    let is_box = names(body)?.child("cNvSpPr").is_some_and(|own| is_on(own, "txBox"));
    let kind = match geometry.as_str() {
        "rect" if is_box => ShapeKind::TextBox,
        "rect" => ShapeKind::Rect,
        "roundRect" => ShapeKind::Rounded,
        "ellipse" => ShapeKind::Ellipse,
        // 始まりだけに矢じりのある線は、向きを取り違えるので触らない。
        "line" | "straightConnector1" if has_end("headEnd") => return None,
        "line" | "straightConnector1" if has_end("tailEnd") => ShapeKind::Arrow,
        "line" | "straightConnector1" => ShapeKind::Line,
        _ => return None,
    };
    let style = body.child("style");
    let styled = |name: &str| {
        let reference = style?.child(name)?;
        (reference.attr("idx").as_deref() != Some("0")).then(|| palette.read_drawing(reference))?
    };
    let fill_of = |parent: Option<&Element>, name: &str| -> Option<Color> {
        let own = parent.and_then(|parent| parent.elements().find(|e| FILLS.contains(&e.local())));
        let Some(own) = own else { return styled(name) };
        match own.local() {
            "solidFill" => palette.read_drawing(own),
            "gradFill" => palette.read_drawing(own.child("gsLst")?.elements().next()?),
            _ => None,
        }
    };
    let width = line.and_then(|line| line.attr("w")?.parse::<f32>().ok()).map(|w| w / POINT);
    let mut shape = Shape {
        fill: if kind.is_line() { None } else { fill_of(Some(look), "fillRef") },
        line: fill_of(line, "lnRef"),
        width: width.unwrap_or(0.75).clamp(0.25, 100.),
        text: String::new(),
        text_color: style
            .and_then(|style| palette.read_drawing(style.child("fontRef")?))
            .unwrap_or(Color::BLACK),
        ..Shape::new(kind)
    };
    if let Some(xfrm) = look.child("xfrm") {
        shape.flip = (is_on(xfrm, "flipH"), is_on(xfrm, "flipV"));
    }
    if let Some(text) = body.child("txBody") {
        let paragraphs = text.elements().filter(|element| element.local() == "p");
        let lines: Vec<String> = paragraphs.map(read_line).collect();
        shape.text = lines.join("\n");
        if let Some(run) = first_run(text) {
            if let Some(size) = run.attr("sz").and_then(|size| size.parse::<f32>().ok()) {
                shape.text_size = (size / 100.).clamp(1., 400.);
            }
            if let Some(color) = run.child("solidFill").and_then(|c| palette.read_drawing(c)) {
                shape.text_color = color;
            }
        }
    }
    Some(shape)
}

fn read_line(paragraph: &Element) -> String {
    let part = |element: &Element| match element.local() {
        "br" => "\n".to_owned(),
        _ => element.child("t").map(Element::text).unwrap_or_default(),
    };
    paragraph.elements().map(part).collect()
}

/// 最初の文字の見た目。
fn first_run(text: &Element) -> Option<&Element> {
    let paragraphs = || text.elements().filter(|element| element.local() == "p");
    let run = paragraphs().flat_map(Element::elements).find_map(|run| run.child("rPr"));
    run.or_else(|| paragraphs().find_map(|paragraph| paragraph.child("endParaRPr")))
}

// ---- 書き込み ----

fn put(parent: &mut Element, new: Element) {
    let rank = |name: &str| {
        SHAPE_ORDER.iter().position(|known| *known == name).unwrap_or(SHAPE_ORDER.len())
    };
    let wanted = rank(new.local());
    let at = parent
        .children
        .iter()
        .position(|child| matches!(child, Node::Element(e) if rank(e.local()) > wanted))
        .unwrap_or(parent.children.len());
    parent.children.insert(at, Node::Element(new));
}

fn color_element(color: Color) -> Element {
    let value = format!("{:06X}", to_number(color));
    Element::new("a:srgbClr").with("xmlns:a", DRAWING).with("val", &value)
}

/// 塗りを、1つの色か「なし」に置き換える。
fn set_fill(parent: &mut Element, color: Option<Color>, first: bool) {
    parent.retain(|element| !FILLS.contains(&element.local()));
    let name = if color.is_some() { "a:solidFill" } else { "a:noFill" };
    let mut fill = Element::new(name).with("xmlns:a", DRAWING);
    fill.children.extend(color.map(|color| Node::Element(color_element(color))));
    if first {
        parent.children.insert(0, Node::Element(fill));
    } else {
        put(parent, fill);
    }
}

/// 図を、今の内容に合わせる。`false` なら、同じ要素では表せない（作り直す）。
pub fn change_figure(anchor: &mut Element, old: &Figure, new: &Figure, grid: &Grid) -> bool {
    match (&old.body, &new.body) {
        (Body::Picture(a), Body::Picture(b)) if a == b => {}
        (Body::Shape(a), Body::Shape(b)) if a.kind == b.kind => {}
        _ => return false,
    }
    if !same_place(&old.placement, &new.placement) {
        write_anchor(anchor, &new.placement, grid);
    }
    let Some(body) = body_mut(anchor) else { return false };
    if old.name != new.name {
        let names = body.elements_mut().find(|element| element.child("cNvPr").is_some());
        if let Some(names) = names.and_then(|names| names.child_mut("cNvPr")) {
            names.set_attr("name", Some(&new.name));
        }
    }
    let (Body::Shape(old), Body::Shape(new)) = (&old.body, &new.body) else { return true };
    if let Some(look) = body.child_mut("spPr") {
        change_look(look, old, new);
    }
    if (&old.text, old.text_size, old.text_color) != (&new.text, new.text_size, new.text_color) {
        change_text(body, old, new);
    }
    true
}

fn change_look(look: &mut Element, old: &Shape, new: &Shape) {
    if old.fill != new.fill {
        set_fill(look, new.fill, false);
    }
    if old.flip != new.flip {
        if look.child("xfrm").is_none() {
            put(look, Element::new("a:xfrm").with("xmlns:a", DRAWING));
        }
        if let Some(xfrm) = look.child_mut("xfrm") {
            xfrm.set_attr("flipH", new.flip.0.then_some("1"));
            xfrm.set_attr("flipV", new.flip.1.then_some("1"));
        }
    }
    if old.line == new.line && old.width == new.width {
        return;
    }
    if look.child("ln").is_none() {
        put(look, Element::new("a:ln").with("xmlns:a", DRAWING));
    }
    let Some(line) = look.child_mut("ln") else { return };
    if old.width != new.width {
        line.set_attr("w", Some(&((new.width * POINT).round() as i64).to_string()));
    }
    if old.line != new.line {
        set_fill(line, new.line, true);
    }
}

/// ファイルに書ける文字だけにする。文字の中の改行（`\u{B}`）は、段落の改行にする。
fn plain(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace(['\u{B}', '\r'], "\n");
    text.chars()
        .filter(|c| {
            matches!(c, '\n' | '\t') || (*c >= ' ' && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
        })
        .collect()
}

/// 文字の大きさと色を変える。変えていないほうは残す。
fn change_run(run: &mut Element, old: &Shape, new: &Shape) {
    if old.text_size != new.text_size {
        run.set_attr("sz", Some(&((new.text_size * 100.).round() as i64).to_string()));
    }
    if old.text_color != new.text_color {
        // 線（`ln`）の後ろ、ほかの前に置く決まり。
        run.retain(|element| !FILLS.contains(&element.local()));
        let line = run
            .children
            .iter()
            .position(|child| matches!(child, Node::Element(element) if element.local() == "ln"));
        let mut fill = Element::new("a:solidFill").with("xmlns:a", DRAWING);
        fill.children.push(Node::Element(color_element(new.text_color)));
        run.children.insert(line.map_or(0, |at| at + 1), Node::Element(fill));
    }
}

fn change_text(body: &mut Element, old: &Shape, new: &Shape) {
    if body.child("txBody").is_none() {
        let name = body.sibling_name("txBody");
        let mut text = Element::new(&name);
        text.children.push(Node::Element(Element::new("a:bodyPr").with("xmlns:a", DRAWING)));
        // `style` の後ろに置く決まり。
        body.children.push(Node::Element(text));
    }
    let Some(text) = body.child_mut("txBody") else { return };
    let mut run = first_run(text).cloned().unwrap_or_else(|| Element::new("a:rPr"));
    change_run(&mut run, old, new);
    if old.text == new.text {
        // 文字が同じなら、部分ごとの太字や段落の配置を残す。
        for piece in
            text.elements_mut().filter(|p| p.local() == "p").flat_map(Element::elements_mut)
        {
            if piece.local() == "endParaRPr" {
                change_run(piece, old, new);
            } else if matches!(piece.local(), "r" | "br" | "fld") {
                if piece.child("rPr").is_none() {
                    let empty = Element::new("a:rPr").with("xmlns:a", DRAWING);
                    piece.children.insert(0, Node::Element(empty));
                }
                if let Some(run) = piece.child_mut("rPr") {
                    change_run(run, old, new);
                }
            }
        }
        return;
    }
    let paragraphs = text.elements().filter(|element| element.local() == "p");
    let owns: Vec<Option<Element>> = paragraphs.map(|p| p.child("pPr").cloned()).collect();
    let renamed = |name: &str| {
        let mut made = Element::new(name).with("xmlns:a", DRAWING);
        for key in ["lang", "altLang", "sz", "b", "i", "u"] {
            if let Some(value) = run.attr(key) {
                made.set_attr(key, Some(&value));
            }
        }
        made.children = run.children.clone();
        made
    };
    text.retain(|element| element.local() != "p");
    for (index, line) in plain(&new.text).split('\n').enumerate() {
        let mut paragraph = Element::new("a:p").with("xmlns:a", DRAWING);
        let own = owns.get(index).or(owns.last()).cloned().flatten();
        paragraph.children.extend(own.map(Node::Element));
        if line.is_empty() {
            paragraph.children.push(Node::Element(renamed("a:endParaRPr")));
        } else {
            let mut piece = Element::new("a:r");
            piece.children.push(Node::Element(renamed("a:rPr")));
            let mut own = Element::new("a:t");
            own.set_text(line);
            piece.children.push(Node::Element(own));
            paragraph.children.push(Node::Element(piece));
        }
        text.children.push(Node::Element(paragraph));
    }
}

/// 新しい図。`id` は図の部品の中での番号、`relation` は画像へのつながり。
pub fn new_figure(
    figure: &Figure,
    id: u32,
    relation: Option<&str>,
    grid: &Grid,
) -> Option<Element> {
    let name = super::xml::escape(&figure.name);
    let named = format!("<xdr:cNvPr id=\"{id}\" name=\"{name}\"/>");
    let size = "<a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/>";
    let made = match &figure.body {
        Body::Picture(picture) => {
            let relation = relation?;
            let [l, t, r, b] = picture.crop.map(|part| (part * 100_000.).round() as i64);
            let crop = if picture.crop == [0.; 4] {
                String::new()
            } else {
                format!("<a:srcRect l=\"{l}\" t=\"{t}\" r=\"{r}\" b=\"{b}\"/>")
            };
            format!(
                "<xdr:pic><xdr:nvPicPr>{named}<xdr:cNvPicPr><a:picLocks noChangeAspect=\"1\"/>\
                 </xdr:cNvPicPr></xdr:nvPicPr><xdr:blipFill><a:blip r:embed=\"{relation}\"/>{crop}\
                 <a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:xfrm>{size}\
                 </a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic>"
            )
        }
        Body::Shape(shape) => {
            let kind = match shape.kind {
                ShapeKind::Rect | ShapeKind::TextBox => "rect",
                ShapeKind::Rounded => "roundRect",
                ShapeKind::Ellipse => "ellipse",
                ShapeKind::Line => "line",
                ShapeKind::Arrow => "straightConnector1",
            };
            let flips = [("flipH", shape.flip.0), ("flipV", shape.flip.1)];
            let flips: String = flips
                .iter()
                .filter(|(_, on)| *on)
                .map(|(name, _)| format!(" {name}=\"1\""))
                .collect();
            let paint = |color: Option<Color>| match color {
                Some(color) => {
                    let color = to_number(color);
                    format!("<a:solidFill><a:srgbClr val=\"{color:06X}\"/></a:solidFill>")
                }
                None => "<a:noFill/>".to_owned(),
            };
            let end =
                if shape.kind == ShapeKind::Arrow { "<a:tailEnd type=\"triangle\"/>" } else { "" };
            let fill = if shape.kind.is_line() { String::new() } else { paint(shape.fill) };
            let look = format!(
                "<xdr:spPr><a:xfrm{flips}>{size}</a:xfrm><a:prstGeom prst=\"{kind}\"><a:avLst/>\
                 </a:prstGeom>{fill}<a:ln w=\"{}\">{}{end}</a:ln></xdr:spPr>",
                (shape.width * POINT).round() as i64,
                paint(shape.line),
            );
            if shape.kind.is_line() {
                format!(
                    "<xdr:cxnSp macro=\"\"><xdr:nvCxnSpPr>{named}<xdr:cNvCxnSpPr/>\
                     </xdr:nvCxnSpPr>{look}</xdr:cxnSp>"
                )
            } else {
                let is_box = shape.kind == ShapeKind::TextBox;
                let own = if is_box { " txBox=\"1\"" } else { "" };
                let (up, align) = if is_box { ("t", "l") } else { ("ctr", "ctr") };
                let run = format!(
                    "lang=\"ja-JP\" altLang=\"en-US\" sz=\"{}\">{}",
                    (shape.text_size * 100.).round() as i64,
                    paint(Some(shape.text_color)),
                );
                let lines: String = plain(&shape.text)
                    .split('\n')
                    .map(|line| {
                        let text = if line.is_empty() {
                            format!("<a:endParaRPr {run}</a:endParaRPr>")
                        } else {
                            let line = super::xml::escape(line);
                            format!("<a:r><a:rPr {run}</a:rPr><a:t>{line}</a:t></a:r>")
                        };
                        format!("<a:p><a:pPr algn=\"{align}\"/>{text}</a:p>")
                    })
                    .collect();
                format!(
                    "<xdr:sp macro=\"\" textlink=\"\"><xdr:nvSpPr>{named}<xdr:cNvSpPr{own}/>\
                     </xdr:nvSpPr>{look}<xdr:txBody><a:bodyPr vertOverflow=\"clip\" wrap=\"square\" \
                     rtlCol=\"0\" anchor=\"{up}\"/><a:lstStyle/>{lines}</xdr:txBody></xdr:sp>"
                )
            }
        }
    };
    let text = format!(
        "<xdr:oneCellAnchor xmlns:xdr=\"{SHEET_DRAWING}\" xmlns:a=\"{DRAWING}\" \
         xmlns:r=\"{RELATION}\"><xdr:from/><xdr:ext cx=\"0\" cy=\"0\"/>{made}<xdr:clientData/>\
         </xdr:oneCellAnchor>"
    );
    let mut anchor = Document::parse(&text).ok()?.root;
    write_anchor(&mut anchor, &figure.placement, grid);
    Some(anchor)
}

/// 画像の部品の、名前の終わりと種類。
pub fn picture_type(kind: PictureKind) -> (&'static str, &'static str) {
    match kind {
        PictureKind::Png => ("png", "image/png"),
        PictureKind::Jpeg => ("jpeg", "image/jpeg"),
    }
}

/// つながりの先の画像。読めない形式なら `None`。
pub fn picture_of(bytes: Vec<u8>) -> Option<Picture> {
    Picture::new(Arc::<[u8]>::from(bytes)).ok()
}
