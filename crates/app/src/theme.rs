//! 色。ライトとダークの2組だけを持ち、画面の各所はここの値を使う。

use gpui::{Hsla, Rgba, WindowAppearance, rgba};

use crate::settings::{Settings, ThemeMode};
use crate::system;

/// ガラスの明るさの限度（sRGB の 0〜1）。上の文字が読めるようにする。
pub fn limit(dark: bool) -> f32 {
    if dark { 0.25 } else { 0.82 }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// ガラスの量（0〜100）。
    pub glass: u8,
    pub text: Rgba,
    pub sub: Rgba,
    /// 窓の下地。
    pub base: Rgba,
    /// 下地から浮かせる面。
    pub card: Rgba,
    pub line: Rgba,
    pub accent: Rgba,
    /// 下地の上に置く、青い文字と印。
    pub accent_text: Rgba,
    pub danger: Rgba,
    pub warning: Rgba,
    /// ソースのコマンド。
    pub command: Rgba,
    pub selection: Rgba,
    /// 数式の中の参照と、表の上の枠。文字にも使う。
    pub refs: [Rgba; 8],
}

impl Theme {
    /// 設定と Windows の状態に合わせた色。
    pub fn current(settings: &Settings, system: WindowAppearance) -> Self {
        // Windows の「透明効果」がオフなら、最も濃いガラスにする。
        let glass = if system::transparency_enabled() { settings.glass } else { 0 };
        Self { glass, ..Self::new(settings.theme, system) }
    }

    /// 選んだ項目や重ねた項目の、色味のない薄い塗り。
    pub fn ink(&self, strength: f32) -> Hsla {
        gpui::hsla(0., 0., if self.dark { 1. } else { 0. }, strength)
    }

    pub fn new(mode: ThemeMode, system: WindowAppearance) -> Self {
        let dark = match mode {
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
            ThemeMode::System => {
                matches!(system, WindowAppearance::Dark | WindowAppearance::VibrantDark)
            }
        };
        if dark {
            Self {
                dark,
                glass: 30,
                text: rgba(0xf5f5f7ff),
                sub: rgba(0xababb4ff),
                base: rgba(0x1a1a1dff),
                card: rgba(0x26262aff),
                line: rgba(0xffffff16),
                accent: rgba(0x1f7ae0ff),
                accent_text: rgba(0x6cb0ffff),
                danger: rgba(0xff6b63ff),
                warning: rgba(0xf0a33aff),
                command: rgba(0x7fb8ffff),
                selection: rgba(0x4c9dff50),
                refs: [
                    rgba(0x4aa3ffff),
                    rgba(0xc77dffff),
                    rgba(0x3ddc68ff),
                    rgba(0xffa733ff),
                    rgba(0xff7a93ff),
                    rgba(0x3fd0e0ff),
                    rgba(0xff8ad8ff),
                    rgba(0xd9c36aff),
                ],
            }
        } else {
            Self {
                dark,
                glass: 30,
                text: rgba(0x1d1d1fff),
                sub: rgba(0x66666dff),
                base: rgba(0xf4f4f7ff),
                card: rgba(0xffffffff),
                line: rgba(0x00000014),
                accent: rgba(0x0068d6ff),
                accent_text: rgba(0x0059b8ff),
                danger: rgba(0xc80013ff),
                warning: rgba(0x9a5b00ff),
                command: rgba(0x0b57a8ff),
                selection: rgba(0x0068d63a),
                refs: [
                    rgba(0x0068d6ff),
                    rgba(0x9334ccff),
                    rgba(0x137333ff),
                    rgba(0xa35200ff),
                    rgba(0xd0103fff),
                    rgba(0x00717fff),
                    rgba(0xb3277fff),
                    rgba(0x6f5a1eff),
                ],
            }
        }
    }
}

pub fn alpha(color: Rgba, a: f32) -> Hsla {
    Rgba { a, ..color }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Rgba) -> f32 {
        let linear = |c: f32| {
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let theme = Theme::new(mode, WindowAppearance::Light);
            for back in [theme.base, theme.card] {
                for color in [theme.text, theme.sub, theme.danger, theme.warning, theme.command] {
                    assert!(contrast(color, back) >= 4.5, "{mode:?} {color:?}");
                }
                for color in theme.refs {
                    assert!(contrast(color, back) >= 4.5, "{mode:?} {color:?}");
                }
            }
            assert!(contrast(gpui::rgb(0xffffff), theme.accent) >= 4.0, "{mode:?}");
            // 選んだ項目：青い文字と、薄い青の下地。
            let mix = |a: f32, b: f32| a * 0.16 + b * 0.84;
            let (on, card) = (theme.accent, theme.card);
            let back =
                Rgba { r: mix(on.r, card.r), g: mix(on.g, card.g), b: mix(on.b, card.b), a: 1. };
            for back in [back, card] {
                assert!(contrast(theme.accent_text, back) >= 4.5, "{mode:?}");
            }
        }
    }
}
