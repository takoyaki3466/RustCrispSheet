//! 画像と図形の往復。

mod common;

use std::io::Cursor;

use common::{part, sample_with};
use rust_crisp_sheet_core::figure::{Body, Order, Picture, Shape, ShapeKind, placed};
use rust_crisp_sheet_core::style::Color;
use rust_crisp_sheet_core::{Book, Pos};
use rust_crisp_sheet_io::Watch;
use rust_crisp_sheet_io::xlsx::{Opened, Template, open, save};

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(book: &Book, template: &Template) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(book, template, out, &Watch::default()).unwrap().into_inner()
}

/// 赤い 1×1 の PNG。
const RED: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D, 0x49, 0x48, 0x44, 0x52, 0, 0, 0,
    1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0x90, 0x77, 0x53, 0xDE, 0, 0, 0, 0x0C, 0x49, 0x44, 0x41, 0x54, 8,
    0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0, 0, 3, 1, 1, 0, 0x18, 0xDD, 0x8D, 0xB0, 0, 0, 0, 0, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

/// 番号とファイルでの場所を除いた、名前と中身。
fn seen(book: &Book) -> Vec<(String, Pos, Body)> {
    let figures = book.figures(0).iter();
    figures.map(|f| (f.name.clone(), f.placement.anchor, f.body.clone())).collect()
}

#[test]
fn figures_survive_and_keep_their_order() {
    let mut book = Book::new();
    let picture = Body::Picture(Picture::new(RED.to_vec()).unwrap());
    let first = book.add_figure(0, placed(Pos::new(2, 2), 120., 80.), picture.clone()).unwrap();
    let kinds = [
        ShapeKind::Rect,
        ShapeKind::Rounded,
        ShapeKind::Ellipse,
        ShapeKind::Line,
        ShapeKind::Arrow,
        ShapeKind::TextBox,
    ];
    for (index, kind) in kinds.into_iter().enumerate() {
        let mut shape = Shape::new(kind);
        shape.width = 2.;
        if kind.is_line() {
            shape.flip = (false, true);
        } else {
            shape.text = "1行目 <A&B>\n\n3行目".into();
            shape.text_color = Color::new(0x12, 0x34, 0x56);
            shape.text_size = 14.;
        }
        if kind == ShapeKind::Ellipse {
            (shape.fill, shape.line) = (None, None);
        }
        let at = placed(Pos::new(8 + 4 * index as u32, 2), 160., 60.);
        book.add_figure(0, at, Body::Shape(shape)).unwrap();
    }
    // 同じ画像をもう1つ。中身は1つだけ書く。
    book.add_figure(0, placed(Pos::new(2, 5), 60., 40.), picture).unwrap();
    let template = Template::blank(book.first_names()).unwrap();
    let bytes = write(&book, &template);
    if let Some(folder) = std::env::var_os("TE_XLSX") {
        std::fs::write(std::path::Path::new(&folder).join("figures.xlsx"), &bytes).unwrap();
    }
    let mut again = load(bytes);
    assert!(again.notes.is_empty(), "{:?}", again.notes);
    assert_eq!(seen(&again.book), seen(&book));

    // 重なりの順・中身・追加・削除。
    let ids: Vec<u32> = again.book.figures(0).iter().map(|figure| figure.id).collect();
    assert_eq!(first, 1);
    again.book.order_figure(0, ids[0], Order::Front).unwrap();
    again.book.remove_figure(0, ids[2]).unwrap();
    again
        .book
        .change_figure(0, ids[1], "変更", |figure| {
            figure.placement.width = 300.;
            figure.name = "見出し".into();
            if let Body::Shape(shape) = &mut figure.body {
                (shape.fill, shape.line, shape.width) = (None, Some(Color::BLACK), 3.);
                shape.text = "変えた".into();
                shape.text_size = 20.;
            }
        })
        .unwrap();
    let line = Body::Shape(Shape::new(ShapeKind::Line));
    let new = again.book.add_figure(0, placed(Pos::new(1, 1), 50., 1.), line).unwrap();
    again.book.order_figure(0, new, Order::Back).unwrap();
    let bytes = write(&again.book, &again.template);
    if let Some(folder) = std::env::var_os("TE_XLSX") {
        std::fs::write(std::path::Path::new(&folder).join("figures2.xlsx"), &bytes).unwrap();
    }
    let last = load(bytes);
    assert_eq!(seen(&last.book), seen(&again.book));
    let wide = last.book.figures(0).iter().find(|figure| figure.name == "見出し").unwrap();
    assert!((wide.placement.width - 300.).abs() < 0.6);
}

/// 直せない図形、知らない属性は残し、触っていない図は1文字も変えない。
#[test]
fn unknown_shapes_and_details_stay() {
    let shape = |id: u32, kind: &str, extra: &str| {
        format!(
            "<xdr:oneCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff>\
             <xdr:row>1</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from>\
             <xdr:ext cx=\"952500\" cy=\"476250\"/><xdr:sp macro=\"[0]!押す\" textlink=\"\">\
             <xdr:nvSpPr><xdr:cNvPr id=\"{id}\" name=\"図{id}\" descr=\"説明\"/><xdr:cNvSpPr/></xdr:nvSpPr>\
             <xdr:spPr><a:prstGeom prst=\"{kind}\"><a:avLst/></a:prstGeom>\
             <a:solidFill><a:srgbClr val=\"FF0000\"/></a:solidFill>{extra}</xdr:spPr></xdr:sp>\
             <xdr:clientData fPrintsWithSheet=\"0\"/></xdr:oneCellAnchor>"
        )
    };
    let effect = "<a:effectLst><a:glow rad=\"63500\"/></a:effectLst>";
    let body = [shape(2, "rect", effect), shape(3, "star5", ""), shape(4, "ellipse", "")].concat();
    let name = "xl/drawings/drawing1.xml";
    let bytes = sample_with(name, "</xdr:wsDr>", &format!("{body}</xdr:wsDr>"));
    let before = part(&bytes, name);
    let mut opened = load(bytes);
    assert_eq!(opened.book.figures(0).len(), 2);
    assert!(opened.notes.iter().any(|note| note.contains("画像や図形が1個")), "{:?}", opened.notes);
    let same = write(&opened.book, &opened.template);
    assert_eq!(part(&same, name), before);

    let id = opened.book.figures(0)[0].id;
    opened
        .book
        .change_figure(0, id, "色", |figure| {
            if let Body::Shape(shape) = &mut figure.body {
                shape.fill = Some(Color::new(0, 0, 255));
            }
        })
        .unwrap();
    let text = part(&write(&opened.book, &opened.template), name);
    for kept in ["star5", "glow", "0000FF", "[0]!押す", "descr=\"説明\"", "fPrintsWithSheet"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
}

#[test]
fn only_what_was_touched_moves_or_changes() {
    let shape = |id: u32, kind: &str, text: &str| {
        format!(
            "<xdr:oneCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff>\
             <xdr:row>1</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from>\
             <xdr:ext cx=\"952500\" cy=\"476250\"/><xdr:sp macro=\"\" textlink=\"\">\
             <xdr:nvSpPr><xdr:cNvPr id=\"{id}\" name=\"図{id}\"/><xdr:cNvSpPr/></xdr:nvSpPr>\
             <xdr:spPr><a:prstGeom prst=\"{kind}\"><a:avLst/></a:prstGeom></xdr:spPr>\
             <xdr:txBody><a:bodyPr/>{text}</xdr:txBody></xdr:sp>\
             <xdr:clientData/></xdr:oneCellAnchor>"
        )
    };
    let text = "<a:p><a:pPr algn=\"l\"/><a:r><a:rPr sz=\"1100\" b=\"1\"/><a:t>太い</a:t></a:r>\
                <a:r><a:rPr sz=\"1100\"/><a:t>細い</a:t></a:r></a:p>\
                <a:p><a:pPr algn=\"r\"/><a:r><a:rPr sz=\"1100\"/><a:t>右</a:t></a:r></a:p>";
    let name = "xl/drawings/drawing1.xml";
    let body = [shape(12, "rect", text), shape(13, "star5", "")].concat();
    let bytes = sample_with(name, "</xdr:wsDr>", &format!("{body}</xdr:wsDr>"));
    let mut opened = load(bytes);
    let book = &mut opened.book;
    let old = book.figures(0)[0].id;
    book.change_figure(0, old, "大きさ", |figure| {
        if let Body::Shape(shape) = &mut figure.body {
            shape.text_size = 20.;
        }
    })
    .unwrap();
    let mut new = Shape::new(ShapeKind::Rect);
    new.text = "上\u{B}下\u{1}".into();
    let id = book.add_figure(0, placed(Pos::new(2, 2), 120., 80.), Body::Shape(new)).unwrap();
    book.order_figure(0, id, Order::Back).unwrap();
    let named = book.figure(0, id).unwrap().name.clone();

    let text = part(&write(book, &opened.template), name);
    let place = |name: &str| text.find(&format!("name=\"{name}\"")).unwrap();
    assert!(place(&named) < place("図12") && place("図12") < place("図13"), "{text}");
    for kept in ["b=\"1\"", "algn=\"r\"", "<a:t>細い</a:t>", "<a:t>上</a:t>", "<a:t>下</a:t>"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
    assert_eq!(text.matches("sz=\"2000\"").count(), 3);
}
