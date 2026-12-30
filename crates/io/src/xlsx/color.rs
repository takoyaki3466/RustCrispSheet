//! ファイルの中の色の書き方を、RGB に直す。

use rust_crisp_sheet_core::style::Color;

use super::xml::{Document, Element};

/// 番号で表す、昔からの色。0〜7 は 8〜15 と同じ。
const INDEXED: [u32; 64] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x000000,
    0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000,
    0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC,
    0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF,
    0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF,
    0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600,
    0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399,
    0x333333,
];

/// テーマの色の並び。セルの書式が使う番号の順（背景・文字・背景2・文字2・アクセント…）。
const OFFICE: [u32; 12] = [
    0xFFFFFF, 0x000000, 0xE7E6E6, 0x44546A, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5,
    0x70AD47, 0x0563C1, 0x954F72,
];

const NAMES: [&str; 12] = [
    "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

pub fn from_number(rgb: u32) -> Color {
    Color::new((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub fn to_number(color: Color) -> u32 {
    u32::from(color.r) << 16 | u32::from(color.g) << 8 | u32::from(color.b)
}

/// `FFRRGGBB` か `RRGGBB`。
fn parse_hex(text: &str) -> Option<Color> {
    let text = text.trim_start_matches('#');
    let text = if text.len() == 8 { text.get(2..)? } else { text };
    (text.len() == 6).then(|| u32::from_str_radix(text, 16).ok().map(from_number))?
}

/// ファイルに書く形（不透明の `FFRRGGBB`）。
pub fn hex(color: Color) -> String {
    format!("FF{:06X}", to_number(color))
}

#[derive(Clone, Debug)]
pub struct Palette {
    theme: [Color; 12],
    indexed: Vec<Color>,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            theme: OFFICE.map(from_number),
            indexed: INDEXED.iter().copied().map(from_number).collect(),
        }
    }
}

impl Palette {
    /// テーマの部品から作る。読めない色は、標準の色のままにする。
    pub fn from_theme(text: Option<&str>) -> Self {
        let mut palette = Self::default();
        let Some(document) = text.and_then(|text| Document::parse(text).ok()) else {
            return palette;
        };
        let scheme = document.root.child("themeElements").and_then(|e| e.child("clrScheme"));
        for part in scheme.into_iter().flat_map(Element::elements) {
            let Some(index) = NAMES.iter().position(|name| *name == part.local()) else { continue };
            let color = part.elements().next().and_then(|color| {
                let name = if color.local() == "sysClr" { "lastClr" } else { "val" };
                parse_hex(&color.attr(name)?)
            });
            if let Some(color) = color {
                palette.theme[index] = color;
            }
        }
        palette
    }

    /// 書式の部品にある、番号の色の置き換え。
    pub fn read_indexed(&mut self, root: &Element) {
        let colors = root.child("colors").and_then(|colors| colors.child("indexedColors"));
        for (index, color) in colors.into_iter().flat_map(Element::elements).enumerate() {
            if let (Some(place), Some(color)) =
                (self.indexed.get_mut(index), color.attr("rgb").and_then(|rgb| parse_hex(&rgb)))
            {
                *place = color;
            }
        }
    }

    /// `<color>` や `<fgColor>` の色。自動なら `None`。
    pub fn read(&self, element: &Element) -> Option<Color> {
        if let Some(rgb) = element.attr("rgb") {
            return parse_hex(&rgb);
        }
        let number = |name| element.attr(name).and_then(|n| n.parse::<usize>().ok());
        if let Some(index) = number("theme") {
            let tint = element.attr("tint").and_then(|tint| tint.parse().ok()).unwrap_or(0.);
            return Some(tinted(*self.theme.get(index)?, tint));
        }
        self.indexed.get(number("indexed")?).copied()
    }

    /// 図形やグラフの色（`solidFill` の中身）。
    pub fn read_drawing(&self, fill: &Element) -> Option<Color> {
        let color = fill.elements().next()?;
        let base = match color.local() {
            "srgbClr" => parse_hex(&color.attr("val")?)?,
            "sysClr" => parse_hex(&color.attr("lastClr")?)?,
            "schemeClr" => {
                let name = color.attr("val")?;
                let name = match name.as_str() {
                    "bg1" => "lt1",
                    "tx1" => "dk1",
                    "bg2" => "lt2",
                    "tx2" => "dk2",
                    name => name,
                };
                self.theme[NAMES.iter().position(|known| *known == name)?]
            }
            _ => return None,
        };
        // 明るさの調整。lumMod を掛けてから lumOff を足す。
        let part = |name: &str| -> Option<f64> {
            Some(color.child(name)?.attr("val")?.parse::<f64>().ok()? / 100_000.)
        };
        let (scale, offset) = (part("lumMod").unwrap_or(1.), part("lumOff").unwrap_or(0.));
        Some(with_lightness(base, |light| light * scale + offset))
    }
}

fn tinted(color: Color, tint: f64) -> Color {
    if tint == 0. {
        return color;
    }
    with_lightness(
        color,
        |light| {
            if tint < 0. { light * (1. + tint) } else { light * (1. - tint) + tint }
        },
    )
}

/// 色合いを保って、明るさ（0〜1）だけを変える。
fn with_lightness(color: Color, change: impl Fn(f64) -> f64) -> Color {
    let [r, g, b] = [color.r, color.g, color.b].map(|part| f64::from(part) / 255.);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let light = (max + min) / 2.;
    let next = change(light).clamp(0., 1.);
    if (next - light).abs() < 1e-9 {
        return color;
    }
    let range = max - min;
    let (mut hue, mut depth) = (0., 0.);
    if range > 0. {
        depth = range / (1. - (2. * light - 1.).abs());
        hue = if max == r {
            ((g - b) / range).rem_euclid(6.)
        } else if max == g {
            (b - r) / range + 2.
        } else {
            (r - g) / range + 4.
        };
    }
    let chroma = (1. - (2. * next - 1.).abs()) * depth;
    let second = chroma * (1. - (hue % 2. - 1.).abs());
    let base = next - chroma / 2.;
    let (r, g, b) = match hue as u32 {
        0 => (chroma, second, 0.),
        1 => (second, chroma, 0.),
        2 => (0., chroma, second),
        3 => (0., second, chroma),
        4 => (second, 0., chroma),
        _ => (chroma, 0., second),
    };
    let part = |value: f64| ((value + base) * 255.).round().clamp(0., 255.) as u8;
    Color::new(part(r), part(g), part(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_indexed_and_tinted_colors_are_resolved() {
        let palette = Palette::default();
        let read = |attributes: &str| palette.read(&Element::with_attributes("color", attributes));
        assert_eq!(read(" rgb=\"FF102030\""), Some(Color::new(16, 32, 48)));
        assert_eq!(read(" theme=\"4\""), Some(from_number(0x4472C4)));
        assert_eq!(read(" indexed=\"10\""), Some(from_number(0xFF0000)));
        assert_eq!(read(" indexed=\"64\""), None);
        assert_eq!(read(" auto=\"1\""), None);
        // Excel が「アクセント1、白+80%」と「白、黒+50%」で見せる色。
        assert_eq!(read(" theme=\"4\" tint=\"0.8\""), Some(from_number(0xDAE3F3)));
        assert_eq!(read(" theme=\"0\" tint=\"-0.5\""), Some(from_number(0x808080)));
    }
}
