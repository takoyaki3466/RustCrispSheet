//! 見た目の設定。theme.rs が使う最小の形。ツールの設定と、ファイルへの保存はここに足す。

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
}

impl Default for Settings {
    fn default() -> Self {
        Self { theme: ThemeMode::System, glass: 30 }
    }
}
