//! 流れ図を SVG にする。外の書体や画像を使わず、1つのファイルで完結する。

use std::fmt::Write;

use crate::chart::{Chart, FONT, LEADING, Node, NodeKind};

const INK: &str = "#1d1d1f";
const LINE: &str = "#8e8e93";
const ACCENT: &str = "#0066cc";

impl Chart {
    /// 白い背景の SVG。
    pub fn to_svg(&self) -> String {
        let mut out = String::new();
        let (width, height) = (self.width.ceil(), self.height.ceil());
        // `String` への書き込みは失敗しない。
        let _ = write!(
            out,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
             viewBox=\"0 0 {width} {height}\" font-size=\"{FONT}\" \
             font-family=\"'Yu Gothic UI', 'Hiragino Sans', 'Noto Sans JP', sans-serif\">\n\
             <rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/>\n"
        );
        for edge in &self.edges {
            let points: Vec<String> = edge.points.iter().map(|(x, y)| format!("{x},{y}")).collect();
            let points = points.join(" ");
            let _ =
                writeln!(out, "<polyline points=\"{points}\" fill=\"none\" stroke=\"{LINE}\"/>");
            if let Some(head) = edge.head() {
                let points = head.map(|(x, y)| format!("{x},{y}")).join(" ");
                let _ = writeln!(out, "<polygon points=\"{points}\" fill=\"{LINE}\"/>");
            }
            if let Some((text, x, y)) = edge.label {
                let _ = writeln!(out, "<text x=\"{x}\" y=\"{y}\" fill=\"{LINE}\">{text}</text>");
            }
        }
        for node in &self.nodes {
            draw_node(node, &mut out);
        }
        out.push_str("</svg>\n");
        out
    }
}

fn draw_node(node: &Node, out: &mut String) {
    let points = node.outline().map(|(x, y)| format!("{x},{y}")).join(" ");
    let (fill, line) = match node.kind {
        NodeKind::Choice | NodeKind::Loop => ("#eaf3ff", ACCENT),
        NodeKind::Trap | NodeKind::Jump => ("#fff4e5", "#b25000"),
        _ => ("#f5f5f7", LINE),
    };
    let _ = if node.is_round() {
        let radius = node.height / 2.;
        writeln!(
            out,
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{radius}\" fill=\"{fill}\" \
             stroke=\"{line}\"/>",
            node.x, node.y, node.width, node.height
        )
    } else {
        writeln!(out, "<polygon points=\"{points}\" fill=\"{fill}\" stroke=\"{line}\"/>")
    };
    if node.kind == NodeKind::Call {
        for x in [node.x + 5., node.x + node.width - 5.] {
            let (top, bottom) = (node.y, node.y + node.height);
            let _ = writeln!(
                out,
                "<line x1=\"{x}\" y1=\"{top}\" x2=\"{x}\" y2=\"{bottom}\" stroke=\"{line}\"/>"
            );
        }
    }
    let middle = node.x + node.width / 2.;
    let mut y = node.y + (node.height - node.text.len() as f32 * LEADING) / 2. + LEADING * 0.72;
    for row in &node.text {
        let _ = writeln!(
            out,
            "<text x=\"{middle}\" y=\"{y}\" text-anchor=\"middle\" fill=\"{INK}\">{}</text>",
            escape(row)
        );
        y += LEADING;
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}') => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
