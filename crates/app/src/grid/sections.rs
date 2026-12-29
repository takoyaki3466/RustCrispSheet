//! 左の「機能の列」と操作盤の区分け（N10）。GPUI に依存しない。

use crate::grid::m4::SidePanel;

/// 機能の列に並ぶ機能。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    File,
    Text,
    Number,
    Table,
    Chart,
    Rules,
    /// 下端に離して置く。
    Settings,
}

impl Section {
    pub const ALL: [Self; 7] = [
        Self::File,
        Self::Text,
        Self::Number,
        Self::Table,
        Self::Chart,
        Self::Rules,
        Self::Settings,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::File => "ファイル",
            Self::Text => "文字",
            Self::Number => "数値",
            Self::Table => "表",
            Self::Chart => "図表",
            Self::Rules => "規則",
            Self::Settings => "設定",
        }
    }

    /// 設定ファイルに書く名前。
    pub fn key(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Text => "text",
            Self::Number => "number",
            Self::Table => "table",
            Self::Chart => "chart",
            Self::Rules => "rules",
            Self::Settings => "settings",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|section| section.key() == key)
    }
}

impl SidePanel {
    /// この細かい設定を置く機能。
    pub fn section(self) -> Section {
        match self {
            Self::Sort | Self::Filter | Self::FindReplace => Section::Table,
            Self::Conditions | Self::Validation => Section::Rules,
            Self::Chart => Section::Chart,
            Self::Csv => Section::File,
        }
    }
}

/// 操作盤の中の、折りたためる見出し。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Books,
    Csv,
    Font,
    Colors,
    Align,
    Border,
    Merge,
    NumberFormat,
    ColumnKind,
    Sort,
    Filter,
    Lines,
    Freeze,
    Find,
    NewChart,
    ChartSettings,
    Conditions,
    Validation,
}

impl Group {
    pub const ALL: [Self; 18] = [
        Self::Books,
        Self::Csv,
        Self::Font,
        Self::Colors,
        Self::Align,
        Self::Border,
        Self::Merge,
        Self::NumberFormat,
        Self::ColumnKind,
        Self::Sort,
        Self::Filter,
        Self::Lines,
        Self::Freeze,
        Self::Find,
        Self::NewChart,
        Self::ChartSettings,
        Self::Conditions,
        Self::Validation,
    ];

    /// あまり使わないので、初めはたたんでおく見出し。
    pub const FOLDED: [Self; 3] = [Self::Border, Self::Merge, Self::Freeze];

    pub fn title(self) -> &'static str {
        match self {
            Self::Books => "開いているブック",
            Self::Csv => "CSV の読み書き",
            Self::Font => "文字",
            Self::Colors => "色",
            Self::Align => "配置",
            Self::Border => "罫線",
            Self::Merge => "中央揃えと結合",
            Self::NumberFormat => "表示形式",
            Self::ColumnKind => "この列に打つもの",
            Self::Sort => "並べ替え",
            Self::Filter => "フィルター",
            Self::Lines => "行と列",
            Self::Freeze => "枠の固定",
            Self::Find => "検索と置換",
            Self::NewChart => "グラフを追加",
            Self::ChartSettings => "選んだグラフ",
            Self::Conditions => "条件付き書式",
            Self::Validation => "入力規則",
        }
    }

    /// 設定ファイルに書く名前。
    pub fn key(self) -> &'static str {
        match self {
            Self::Books => "books",
            Self::Csv => "csv",
            Self::Font => "font",
            Self::Colors => "colors",
            Self::Align => "align",
            Self::Border => "border",
            Self::Merge => "merge",
            Self::NumberFormat => "format",
            Self::ColumnKind => "kind",
            Self::Sort => "sort",
            Self::Filter => "filter",
            Self::Lines => "lines",
            Self::Freeze => "freeze",
            Self::Find => "find",
            Self::NewChart => "new-chart",
            Self::ChartSettings => "chart",
            Self::Conditions => "conditions",
            Self::Validation => "validation",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|group| group.key() == key)
    }

    /// 見出しの中で開く細かい設定。
    pub fn detail(self) -> Option<SidePanel> {
        Some(match self {
            Self::Csv => SidePanel::Csv,
            Self::Sort => SidePanel::Sort,
            Self::Filter => SidePanel::Filter,
            Self::Find => SidePanel::FindReplace,
            Self::ChartSettings => SidePanel::Chart,
            Self::Conditions => SidePanel::Conditions,
            Self::Validation => SidePanel::Validation,
            _ => return None,
        })
    }

    /// 細かい設定だけを持ち、開くことがその設定を開くことになる見出し。
    /// 入力欄を共有しているので、同時に1つしか開かない。
    pub fn only_detail(self) -> bool {
        self.detail().is_some() && !matches!(self, Self::Sort | Self::Filter)
    }

    pub fn is_open(self, folded: &[Self], detail: Option<SidePanel>) -> bool {
        let active = detail.is_some() && self.detail() == detail;
        active || (!self.only_detail() && !folded.contains(&self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_and_read_back() {
        for section in Section::ALL {
            assert_eq!(Section::from_key(section.key()), Some(section));
        }
        for group in Group::ALL {
            assert_eq!(Group::from_key(group.key()), Some(group));
        }
        assert_eq!(Section::from_key("x"), None);
    }

    #[test]
    fn open_groups_follow_folding_and_details() {
        let folded = Group::FOLDED;
        assert!(Group::Font.is_open(&folded, None));
        assert!(!Group::Border.is_open(&folded, None));
        // たたんであっても、細かい設定を開いている間は見せる。
        assert!(Group::Sort.is_open(&[Group::Sort], Some(SidePanel::Sort)));
        assert!(!Group::Sort.is_open(&[Group::Sort], None));
        // 入力欄を共有する見出しは、その設定を開いているときだけ開く。
        assert!(!Group::Conditions.is_open(&[], None));
        assert!(!Group::Conditions.is_open(&[], Some(SidePanel::Validation)));
        assert!(Group::Conditions.is_open(&[], Some(SidePanel::Conditions)));
    }
}
