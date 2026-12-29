//! 見た目の設定と保存。theme.rs が使う最小の形を保ちつつ、設定ファイルへ読み書きする。

use std::path::PathBuf;

use crate::grid::sections::{Group, Section};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: ThemeMode,
    /// ガラスの量（0〜100）。
    pub glass: u8,
    /// 開いている機能の操作盤。
    pub section: Option<Section>,
    /// 操作盤の中で、たたんである見出し。
    pub folded: Vec<Group>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { theme: ThemeMode::System, glass: 30, section: None, folded: Group::FOLDED.to_vec() }
    }
}

impl Settings {
    /// 設定ファイルの場所。`APPDATA` がなければ空を返す。
    pub fn file_path() -> Option<PathBuf> {
        // テストでは、ふだんの設定と控えに触れない。
        if cfg!(test) {
            let folder = format!("TableEditor-test-{}", std::process::id());
            return Some(std::env::temp_dir().join(folder).join("settings.txt"));
        }
        std::env::var_os("APPDATA")
            .filter(|dir| !dir.is_empty())
            .map(|dir| PathBuf::from(dir).join("TableEditor").join("settings.txt"))
    }

    /// 設定ファイルから読む。読めないときは既定値を返す。
    pub fn load() -> Self {
        Self::file_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// 設定ファイルへ保存する。
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = Self::file_path() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.serialize())
    }

    pub fn serialize(&self) -> String {
        let theme = match self.theme {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        let section = self.section.map_or("", Section::key);
        let folded = self.folded.iter().map(|group| group.key()).collect::<Vec<_>>().join(",");
        format!(
            "theme={theme}\nglass={}\nsection={section}\nfolded={folded}\n",
            self.glass.min(100)
        )
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            match key {
                "theme" => {
                    settings.theme = match value {
                        "light" => ThemeMode::Light,
                        "dark" => ThemeMode::Dark,
                        _ => ThemeMode::System,
                    };
                }
                "glass" => {
                    if let Ok(value) = value.parse::<u8>() {
                        settings.glass = value.min(100);
                    }
                }
                "section" => settings.section = Section::from_key(value),
                "folded" => {
                    settings.folded =
                        value.split(',').filter_map(|key| Group::from_key(key.trim())).collect();
                }
                _ => {}
            }
        }
        settings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_invalid_values() {
        let saved = Settings {
            theme: ThemeMode::Dark,
            glass: 65,
            section: Some(Section::Table),
            folded: vec![Group::Font, Group::Find],
        };
        assert_eq!(Settings::parse(&saved.serialize()), saved);

        let clamped = Settings::parse("theme=light\nglass=250\nunknown=1\n");
        assert_eq!(
            clamped,
            Settings { theme: ThemeMode::Light, glass: 100, ..Settings::default() }
        );

        // すべて開いた状態も、そのまま覚える。
        let opened = Settings { folded: Vec::new(), ..Settings::default() };
        assert_eq!(Settings::parse(&opened.serialize()), opened);

        let broken = Settings::parse("theme=weird\nglass=abc\nsection=x\n");
        assert_eq!(broken, Settings::default());
    }
}
