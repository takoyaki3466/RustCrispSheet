//! 見た目の設定と保存。theme.rs が使う最小の形を保ちつつ、設定ファイルへ読み書きする。

use std::path::{Path, PathBuf};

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
    /// 数式の欄を縦に広げているか。
    pub formula_open: bool,
    /// 広げた数式の欄の高さ。`None` なら、中身に合わせる。
    pub formula_height: Option<u16>,
    /// 変更履歴に残す名前。空なら、Windows の利用者名を使う。
    pub user: String,
    /// 変更履歴と版を残さないと答えたフォルダ。
    pub declined: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            glass: 30,
            section: None,
            folded: Group::FOLDED.to_vec(),
            formula_open: false,
            formula_height: None,
            user: String::new(),
            declined: Vec::new(),
        }
    }
}

/// 設定ファイルの書き方の版。見出しが増えたときに、前の版の既定を補う。
const VERSION: u32 = 2;

impl Settings {
    /// 設定ファイルの場所。`APPDATA` がなければ空を返す。
    pub fn file_path() -> Option<PathBuf> {
        // テストでは、ふだんの設定と控えに触れない。
        if cfg!(test) {
            let folder = format!("RustCrispSheet-test-{}", std::process::id());
            return Some(std::env::temp_dir().join(folder).join("settings.txt"));
        }
        std::env::var_os("APPDATA")
            .filter(|dir| !dir.is_empty())
            .map(|dir| PathBuf::from(dir).join("RustCrispSheet").join("settings.txt"))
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

    /// 変更履歴に残す名前。
    pub fn user_name(&self) -> String {
        let name = self.user.trim();
        if name.is_empty() { crate::system::user() } else { name.to_owned() }
    }

    /// `folder` に変更履歴と版を残すかを覚える。
    pub fn decline_history(&mut self, folder: &Path, declined: bool) {
        self.declined.retain(|known| known != folder);
        if declined {
            self.declined.push(folder.to_owned());
        }
    }

    pub fn serialize(&self) -> String {
        let theme = match self.theme {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        };
        let section = self.section.map_or("", Section::key);
        let folded = self.folded.iter().map(|group| group.key()).collect::<Vec<_>>().join(",");
        let mut text = format!(
            "version={VERSION}\ntheme={theme}\nglass={}\nsection={section}\nfolded={folded}\n",
            self.glass.min(100)
        );
        if self.formula_open {
            text.push_str("formula=open\n");
        }
        if let Some(height) = self.formula_height {
            text.push_str(&format!("formula-height={height}\n"));
        }
        let user = self.user.trim();
        if !user.is_empty() && !user.contains(char::is_control) {
            text.push_str(&format!("user={user}\n"));
        }
        for folder in &self.declined {
            // 文字にできない名前は書かない。次に保存するときに、もう一度確かめる。
            if let Some(folder) = folder.to_str().filter(|f| !f.contains(char::is_control)) {
                text.push_str(&format!("no-history={folder}\n"));
            }
        }
        text
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        let mut version = 1u32;
        let mut has_folded = false;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            match key {
                "version" => {
                    if let Ok(value) = value.parse::<u32>() {
                        version = value;
                    }
                }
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
                "formula" => settings.formula_open = value == "open",
                "formula-height" => settings.formula_height = value.parse().ok(),
                "user" => settings.user = value.to_owned(),
                "no-history" if !value.is_empty() => settings.declined.push(PathBuf::from(value)),
                "section" => settings.section = Section::from_key(value),
                "folded" => {
                    has_folded = true;
                    settings.folded =
                        value.split(',').filter_map(|key| Group::from_key(key.trim())).collect();
                }
                _ => {}
            }
        }
        if has_folded && version < 2 {
            for group in Group::FOLDED_FUNCTIONS {
                if !settings.folded.contains(&group) {
                    settings.folded.push(group);
                }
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
            formula_open: true,
            formula_height: Some(240),
            user: "山田 = 太郎".to_owned(),
            declined: vec![PathBuf::from("C:\\a=b\\表"), PathBuf::from("D:\\")],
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

    #[test]
    fn previous_version_folds_new_function_groups_by_default() {
        let old = Settings::parse("theme=light\nglass=30\nsection=text\nfolded=merge,freeze\n");
        assert!(!old.folded.contains(&Group::Border));
        assert!(old.folded.contains(&Group::Merge));
        assert!(old.folded.contains(&Group::Freeze));
        for group in Group::FOLDED_FUNCTIONS {
            assert!(old.folded.contains(&group));
        }
        assert!(!old.folded.contains(&Group::FnTotal));
        assert!(!old.folded.contains(&Group::FnLookup));
        assert!(!old.folded.contains(&Group::FnLogic));

        let fn_saved = Settings {
            section: Some(Section::Function),
            folded: vec![Group::FnTotal],
            ..Settings::default()
        };
        assert_eq!(Settings::parse(&fn_saved.serialize()), fn_saved);
    }
}
