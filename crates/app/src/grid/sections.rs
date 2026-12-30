//! 左の「機能の列」と操作盤の区分け（N10）。GPUI に依存しない。

use rust_crisp_sheet_core::help::Purpose;

use crate::grid::m4::SidePanel;

/// 機能の列に並ぶ機能。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    File,
    Text,
    Number,
    Function,
    Table,
    Chart,
    Rules,
    Macro,
    History,
    /// 下端に離して置く。
    Settings,
}

impl Section {
    pub const ALL: [Self; 10] = [
        Self::File,
        Self::Text,
        Self::Number,
        Self::Function,
        Self::Table,
        Self::Chart,
        Self::Rules,
        Self::Macro,
        Self::History,
        Self::Settings,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::File => "ファイル",
            Self::Text => "文字",
            Self::Number => "数値",
            Self::Function => "関数",
            Self::Table => "表",
            Self::Chart => "図表",
            Self::Rules => "規則",
            Self::Macro => "マクロ",
            Self::History => "履歴",
            Self::Settings => "設定",
        }
    }

    /// 設定ファイルに書く名前。
    pub fn key(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Text => "text",
            Self::Number => "number",
            Self::Function => "function",
            Self::Table => "table",
            Self::Chart => "chart",
            Self::Rules => "rules",
            Self::Macro => "macro",
            Self::History => "history",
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
    Breakdown,
    Guessed,
    FnTotal,
    FnLookup,
    FnLogic,
    FnText,
    FnDate,
    FnMath,
    FnStatistics,
    FnFinance,
    FnArray,
    FnEngineering,
    FnInformation,
    Sort,
    Filter,
    Table,
    Pivot,
    Lines,
    Freeze,
    Find,
    Notes,
    Names,
    NewChart,
    ChartSettings,
    NewFigure,
    FigureSettings,
    Conditions,
    Validation,
    Sharing,
    Changes,
    Versions,
}

impl Group {
    pub const ALL: [Self; 40] = [
        Self::Books,
        Self::Csv,
        Self::Font,
        Self::Colors,
        Self::Align,
        Self::Border,
        Self::Merge,
        Self::NumberFormat,
        Self::ColumnKind,
        Self::Breakdown,
        Self::Guessed,
        Self::FnTotal,
        Self::FnLookup,
        Self::FnLogic,
        Self::FnText,
        Self::FnDate,
        Self::FnMath,
        Self::FnStatistics,
        Self::FnFinance,
        Self::FnArray,
        Self::FnEngineering,
        Self::FnInformation,
        Self::Sort,
        Self::Filter,
        Self::Table,
        Self::Pivot,
        Self::Lines,
        Self::Freeze,
        Self::Find,
        Self::Notes,
        Self::Names,
        Self::NewChart,
        Self::ChartSettings,
        Self::NewFigure,
        Self::FigureSettings,
        Self::Conditions,
        Self::Validation,
        Self::Sharing,
        Self::Changes,
        Self::Versions,
    ];

    /// 関数の分類のうち、初めはたたんでおく見出し。前の版の設定を読むときにも補う。
    pub const FOLDED_FUNCTIONS: [Self; 8] = [
        Self::FnText,
        Self::FnDate,
        Self::FnMath,
        Self::FnStatistics,
        Self::FnFinance,
        Self::FnArray,
        Self::FnEngineering,
        Self::FnInformation,
    ];

    /// あまり使わないので、初めはたたんでおく見出し。
    pub const FOLDED: [Self; 14] = [
        Self::Table,
        Self::Notes,
        Self::Names,
        Self::Border,
        Self::Merge,
        Self::Freeze,
        Self::FnText,
        Self::FnDate,
        Self::FnMath,
        Self::FnStatistics,
        Self::FnFinance,
        Self::FnArray,
        Self::FnEngineering,
        Self::FnInformation,
    ];

    /// 関数の目的に対応する見出し。
    pub fn for_purpose(purpose: Purpose) -> Self {
        match purpose {
            Purpose::Total => Self::FnTotal,
            Purpose::Lookup => Self::FnLookup,
            Purpose::Logic => Self::FnLogic,
            Purpose::Text => Self::FnText,
            Purpose::Date => Self::FnDate,
            Purpose::Math => Self::FnMath,
            Purpose::Statistics => Self::FnStatistics,
            Purpose::Finance => Self::FnFinance,
            Purpose::Array => Self::FnArray,
            Purpose::Engineering => Self::FnEngineering,
            Purpose::Information => Self::FnInformation,
        }
    }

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
            Self::Breakdown => "数式の分解",
            Self::Guessed => "推測した数式",
            Self::FnTotal => Purpose::Total.name(),
            Self::FnLookup => Purpose::Lookup.name(),
            Self::FnLogic => Purpose::Logic.name(),
            Self::FnText => Purpose::Text.name(),
            Self::FnDate => Purpose::Date.name(),
            Self::FnMath => Purpose::Math.name(),
            Self::FnStatistics => Purpose::Statistics.name(),
            Self::FnFinance => Purpose::Finance.name(),
            Self::FnArray => Purpose::Array.name(),
            Self::FnEngineering => Purpose::Engineering.name(),
            Self::FnInformation => Purpose::Information.name(),
            Self::Sort => "並べ替え",
            Self::Filter => "フィルター",
            Self::Table => "テーブル",
            Self::Pivot => "ピボットテーブル",
            Self::Lines => "行と列",
            Self::Freeze => "枠の固定",
            Self::Find => "検索と置換",
            Self::Notes => "コメント",
            Self::Names => "名前",
            Self::NewChart => "グラフを追加",
            Self::ChartSettings => "選んだグラフ",
            Self::NewFigure => "画像と図形を追加",
            Self::FigureSettings => "選んだ画像か図形",
            Self::Conditions => "条件付き書式",
            Self::Validation => "入力規則",
            Self::Sharing => "共有",
            Self::Changes => "変更",
            Self::Versions => "版",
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
            Self::Breakdown => "breakdown",
            Self::Guessed => "guessed",
            Self::FnTotal => "fn-total",
            Self::FnLookup => "fn-lookup",
            Self::FnLogic => "fn-logic",
            Self::FnText => "fn-text",
            Self::FnDate => "fn-date",
            Self::FnMath => "fn-math",
            Self::FnStatistics => "fn-statistics",
            Self::FnFinance => "fn-finance",
            Self::FnArray => "fn-array",
            Self::FnEngineering => "fn-engineering",
            Self::FnInformation => "fn-information",
            Self::Sort => "sort",
            Self::Filter => "filter",
            Self::Table => "table",
            Self::Pivot => "pivot",
            Self::Lines => "lines",
            Self::Freeze => "freeze",
            Self::Find => "find",
            Self::Notes => "notes",
            Self::Names => "names",
            Self::NewChart => "new-chart",
            Self::ChartSettings => "chart",
            Self::NewFigure => "new-figure",
            Self::FigureSettings => "figure",
            Self::Conditions => "conditions",
            Self::Validation => "validation",
            Self::Sharing => "sharing",
            Self::Changes => "changes",
            Self::Versions => "versions",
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
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn keys_are_unique_and_read_back() {
        let mut section_keys = BTreeSet::new();
        for section in Section::ALL {
            assert!(section_keys.insert(section.key()));
            assert_eq!(Section::from_key(section.key()), Some(section));
        }
        let mut group_keys = BTreeSet::new();
        for group in Group::ALL {
            assert!(group_keys.insert(group.key()));
            assert_eq!(Group::from_key(group.key()), Some(group));
        }
        assert_eq!(Section::from_key("function"), Some(Section::Function));
        assert_eq!(Section::from_key("x"), None);
    }

    #[test]
    fn open_groups_follow_folding_and_details() {
        let folded = Group::FOLDED;
        assert!(Group::Font.is_open(&folded, None));
        assert!(!Group::Border.is_open(&folded, None));
        // 関数の分類は、集計・検索と参照・条件と推測だけ初めから開く。
        assert!(Group::Guessed.is_open(&folded, None));
        assert!(Group::FnTotal.is_open(&folded, None));
        assert!(Group::FnLookup.is_open(&folded, None));
        assert!(Group::FnLogic.is_open(&folded, None));
        for group in Group::FOLDED_FUNCTIONS {
            assert!(!group.is_open(&folded, None));
        }
        for purpose in Purpose::ALL {
            assert_eq!(Group::for_purpose(purpose).title(), purpose.name());
        }
        // たたんであっても、細かい設定を開いている間は見せる。
        assert!(Group::Sort.is_open(&[Group::Sort], Some(SidePanel::Sort)));
        assert!(!Group::Sort.is_open(&[Group::Sort], None));
        // 入力欄を共有する見出しは、その設定を開いているときだけ開く。
        assert!(!Group::Conditions.is_open(&[], None));
        assert!(!Group::Conditions.is_open(&[], Some(SidePanel::Validation)));
        assert!(Group::Conditions.is_open(&[], Some(SidePanel::Conditions)));
    }
}
