//! コマンド検索（Ctrl+K）の一覧・ひらがな/別名検索・実行可否と理由（GPUI 非依存）。

use rust_crisp_sheet_core::Frozen;
use rust_crisp_sheet_core::address::Pos;
use rust_crisp_sheet_core::figure::ShapeKind;

/// 実行できるすべてのコマンド。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandId {
    ToggleBold,
    ToggleItalic,
    ToggleUnderline,
    ToggleStrikethrough,
    OpenFormat,
    AlignLeft,
    AlignCenter,
    AlignRight,
    CenterAcross,
    ToggleWrap,
    OpenWriting,
    ToggleFormula,
    IndentIncrease,
    IndentDecrease,
    BorderGrid,
    BorderOuter,
    BorderClear,
    FormatGeneral,
    FormatNumber,
    FormatCurrency,
    FormatPercent,
    FormatDate,
    MergeCells,
    UnmergeCells,
    SortAscending,
    SortDescending,
    OpenSort,
    ToggleFilter,
    ClearFilter,
    OpenFind,
    OpenReplace,
    FreezeTopRow,
    FreezeFirstCol,
    FreezeAtActive,
    Unfreeze,
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    FillDown,
    FillRight,
    ClearCells,
    InsertRows,
    DeleteRows,
    InsertCols,
    DeleteCols,
    HideRows,
    ShowRows,
    HideCols,
    ShowCols,
    EditNote,
    DeleteNote,
    ShowNotes,
    AddName,
    ShowNames,
    MakeTable,
    MakePivot,
    RefreshPivot,
    InsertPicture,
    InsertShape(ShapeKind),
    Print,
    OpenConditions,
    OpenValidation,
    OpenList,
    KindAuto,
    KindText,
    KindNumber,
    KindDate,
    ChartColumn,
    ChartBar,
    ChartLine,
    ChartPie,
    ChartScatter,
    OpenCsv,
    AddSheet,
    NewBook,
    OpenBook,
    SaveBook,
    SaveBookAs,
    OpenSettings,
}

/// 1つのコマンドの定義。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandEntry {
    pub id: CommandId,
    pub name: &'static str,
    pub category: &'static str,
    pub shortcut: Option<&'static str>,
    pub aliases: &'static [&'static str],
}

/// 検索に一致したコマンドと、いま使えない場合の理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandMatch {
    pub entry: &'static CommandEntry,
    pub disabled_reason: Option<String>,
}

impl CommandId {
    /// 一覧の中での番号。画面の部品の名前に使う。
    pub fn number(self) -> usize {
        ALL_COMMANDS.iter().position(|entry| entry.id == self).unwrap_or(ALL_COMMANDS.len())
    }
}

/// コマンドの有効・無効を判定するための現在状態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandContext {
    pub can_undo: bool,
    pub can_redo: bool,
    pub selection_single: bool,
    pub has_merge_in_selection: bool,
    pub has_filter: bool,
    pub has_filter_conditions: bool,
    pub frozen: Frozen,
    pub active_cell: Pos,
    pub is_csv: bool,
    pub has_list: bool,
    pub is_busy: bool,
}

impl Default for CommandContext {
    fn default() -> Self {
        Self {
            can_undo: false,
            can_redo: false,
            selection_single: false,
            has_merge_in_selection: false,
            has_filter: false,
            has_filter_conditions: false,
            frozen: Frozen::default(),
            active_cell: Pos::new(1, 1),
            is_csv: false,
            has_list: false,
            is_busy: false,
        }
    }
}

pub const ALL_COMMANDS: &[CommandEntry] = &[
    CommandEntry {
        id: CommandId::ToggleBold,
        name: "太字",
        category: "書式",
        shortcut: Some("Ctrl+B"),
        aliases: &["ふとじ", "ぼーるど", "bold", "b"],
    },
    CommandEntry {
        id: CommandId::ToggleItalic,
        name: "斜体",
        category: "書式",
        shortcut: Some("Ctrl+I"),
        aliases: &["しゃたい", "いたりっく", "italic", "i"],
    },
    CommandEntry {
        id: CommandId::ToggleUnderline,
        name: "下線",
        category: "書式",
        shortcut: Some("Ctrl+U"),
        aliases: &["かせん", "あんだーらいん", "underline", "u"],
    },
    CommandEntry {
        id: CommandId::ToggleStrikethrough,
        name: "取り消し線",
        category: "書式",
        shortcut: Some("Ctrl+5"),
        aliases: &["とりけしせん", "うちけしせん", "strikethrough", "strike"],
    },
    CommandEntry {
        id: CommandId::OpenFormat,
        name: "セルの書式設定",
        category: "書式",
        shortcut: Some("Ctrl+1"),
        aliases: &["しょしき", "ふぉーまっと", "いろ", "ぬり", "しょたい", "format", "style"],
    },
    CommandEntry {
        id: CommandId::AlignLeft,
        name: "左揃え",
        category: "配置",
        shortcut: None,
        aliases: &["ひだりぞろえ", "ひだりよせ", "left", "align"],
    },
    CommandEntry {
        id: CommandId::AlignCenter,
        name: "中央揃え",
        category: "配置",
        shortcut: None,
        aliases: &["ちゅうおうぞろえ", "まんなか", "center", "align"],
    },
    CommandEntry {
        id: CommandId::AlignRight,
        name: "右揃え",
        category: "配置",
        shortcut: None,
        aliases: &["みぎぞろえ", "みぎよせ", "right", "align"],
    },
    CommandEntry {
        id: CommandId::CenterAcross,
        name: "選択範囲内で中央（結合しない）",
        category: "配置",
        shortcut: None,
        aliases: &[
            "せんたくはんいないでちゅうおう",
            "ちゅうおう",
            "けつごう",
            "center across",
            "merge",
        ],
    },
    CommandEntry {
        id: CommandId::ToggleWrap,
        name: "折り返して全体を表示",
        category: "配置",
        shortcut: None,
        aliases: &["おりかえし", "wrap"],
    },
    CommandEntry {
        id: CommandId::OpenWriting,
        name: "広い文章欄で書く",
        category: "編集",
        shortcut: Some("Ctrl+E"),
        aliases: &["ぶんしょう", "ながいぶん", "めも", "text", "note"],
    },
    CommandEntry {
        id: CommandId::ToggleFormula,
        name: "数式の欄を広げる・たたむ",
        category: "編集",
        shortcut: Some("Ctrl+Shift+U"),
        aliases: &["すうしき", "ひろげる", "いれこ", "formula", "expand"],
    },
    CommandEntry {
        id: CommandId::IndentIncrease,
        name: "字下げを増やす",
        category: "配置",
        shortcut: None,
        aliases: &["じさげ", "いんでんと", "indent"],
    },
    CommandEntry {
        id: CommandId::IndentDecrease,
        name: "字下げを減らす",
        category: "配置",
        shortcut: None,
        aliases: &["じさげ", "いんでんと", "outdent", "indent"],
    },
    CommandEntry {
        id: CommandId::BorderGrid,
        name: "格子の罫線",
        category: "罫線",
        shortcut: None,
        aliases: &["けいせん", "こうし", "わくせん", "border", "grid"],
    },
    CommandEntry {
        id: CommandId::BorderOuter,
        name: "外枠の罫線",
        category: "罫線",
        shortcut: None,
        aliases: &["けいせん", "そとわく", "border", "outer"],
    },
    CommandEntry {
        id: CommandId::BorderClear,
        name: "罫線を消す",
        category: "罫線",
        shortcut: None,
        aliases: &["けいせん", "わくせんなし", "border", "clear"],
    },
    CommandEntry {
        id: CommandId::FormatGeneral,
        name: "表示形式を標準にする",
        category: "表示形式",
        shortcut: None,
        aliases: &["ひょうじけいしき", "ひょうじゅん", "general"],
    },
    CommandEntry {
        id: CommandId::FormatNumber,
        name: "表示形式を桁区切りにする",
        category: "表示形式",
        shortcut: None,
        aliases: &["ひょうじけいしき", "けたぎり", "かんま", "すうち", "number"],
    },
    CommandEntry {
        id: CommandId::FormatCurrency,
        name: "表示形式を通貨（円）にする",
        category: "表示形式",
        shortcut: None,
        aliases: &["ひょうじけいしき", "つうか", "えん", "きんがく", "currency", "yen"],
    },
    CommandEntry {
        id: CommandId::FormatPercent,
        name: "表示形式をパーセントにする",
        category: "表示形式",
        shortcut: None,
        aliases: &["ひょうじけいしき", "ぱーせんと", "わりあい", "percent", "%"],
    },
    CommandEntry {
        id: CommandId::FormatDate,
        name: "表示形式を日付にする",
        category: "表示形式",
        shortcut: None,
        aliases: &["ひょうじけいしき", "ひづけ", "date"],
    },
    CommandEntry {
        id: CommandId::MergeCells,
        name: "セルを結合",
        category: "結合",
        shortcut: None,
        aliases: &["せるをけつごう", "けつごう", "まーじ", "merge"],
    },
    CommandEntry {
        id: CommandId::UnmergeCells,
        name: "セルの結合を解除",
        category: "結合",
        shortcut: None,
        aliases: &["けつごうかいじょ", "けつごうをはずす", "unmerge"],
    },
    CommandEntry {
        id: CommandId::SortAscending,
        name: "昇順で並べ替え",
        category: "データ",
        shortcut: None,
        aliases: &["ならべかえ", "しょうじゅん", "そーと", "sort", "asc"],
    },
    CommandEntry {
        id: CommandId::SortDescending,
        name: "降順で並べ替え",
        category: "データ",
        shortcut: None,
        aliases: &["ならべかえ", "こうじゅん", "そーと", "sort", "desc"],
    },
    CommandEntry {
        id: CommandId::OpenSort,
        name: "並べ替えの設定",
        category: "データ",
        shortcut: None,
        aliases: &["ならべかえ", "ふくすうれつ", "そーと", "sort"],
    },
    CommandEntry {
        id: CommandId::ToggleFilter,
        name: "フィルターのオン・オフ",
        category: "データ",
        shortcut: Some("Ctrl+Shift+L"),
        aliases: &["ふぃるたー", "しぼりこみ", "ちゅうしゅつ", "filter"],
    },
    CommandEntry {
        id: CommandId::ClearFilter,
        name: "フィルターを解除",
        category: "データ",
        shortcut: None,
        aliases: &["ふぃるたーかいじょ", "しぼりこみかいじょ", "clear filter"],
    },
    CommandEntry {
        id: CommandId::OpenFind,
        name: "検索",
        category: "検索",
        shortcut: Some("Ctrl+F"),
        aliases: &["けんさく", "さがす", "find", "search"],
    },
    CommandEntry {
        id: CommandId::OpenReplace,
        name: "検索と置換",
        category: "検索",
        shortcut: Some("Ctrl+H"),
        aliases: &["ちかん", "おきかえ", "けんさく", "replace"],
    },
    CommandEntry {
        id: CommandId::FreezeTopRow,
        name: "先頭行を固定",
        category: "表示",
        shortcut: None,
        aliases: &["わくのこてい", "せんとうぎょう", "ふりーず", "freeze", "row"],
    },
    CommandEntry {
        id: CommandId::FreezeFirstCol,
        name: "先頭列を固定",
        category: "表示",
        shortcut: None,
        aliases: &["わくのこてい", "せんとうれつ", "ふりーず", "freeze", "col"],
    },
    CommandEntry {
        id: CommandId::FreezeAtActive,
        name: "選択セルの手前で枠を固定",
        category: "表示",
        shortcut: None,
        aliases: &["わくのこてい", "こてい", "ふりーず", "freeze", "pane"],
    },
    CommandEntry {
        id: CommandId::Unfreeze,
        name: "枠の固定を解除",
        category: "表示",
        shortcut: None,
        aliases: &["わくのこていかいじょ", "こていかいじょ", "unfreeze"],
    },
    CommandEntry {
        id: CommandId::Undo,
        name: "元に戻す",
        category: "編集",
        shortcut: Some("Ctrl+Z"),
        aliases: &["もとにもどす", "とりけし", "undo"],
    },
    CommandEntry {
        id: CommandId::Redo,
        name: "やり直す",
        category: "編集",
        shortcut: Some("Ctrl+Y"),
        aliases: &["やりなおす", "redo"],
    },
    CommandEntry {
        id: CommandId::Copy,
        name: "コピー",
        category: "編集",
        shortcut: Some("Ctrl+C"),
        aliases: &["こぴー", "ふくせい", "copy"],
    },
    CommandEntry {
        id: CommandId::Cut,
        name: "切り取り",
        category: "編集",
        shortcut: Some("Ctrl+X"),
        aliases: &["きりとり", "かっと", "cut"],
    },
    CommandEntry {
        id: CommandId::Paste,
        name: "貼り付け",
        category: "編集",
        shortcut: Some("Ctrl+V"),
        aliases: &["はりつけ", "ぺーすと", "paste"],
    },
    CommandEntry {
        id: CommandId::FillDown,
        name: "下へフィル",
        category: "編集",
        shortcut: Some("Ctrl+D"),
        aliases: &["したへふぃる", "ふぃる", "fill"],
    },
    CommandEntry {
        id: CommandId::FillRight,
        name: "右へフィル",
        category: "編集",
        shortcut: Some("Ctrl+R"),
        aliases: &["みぎへふぃる", "ふぃる", "fill"],
    },
    CommandEntry {
        id: CommandId::ClearCells,
        name: "内容を消去",
        category: "編集",
        shortcut: Some("Delete"),
        aliases: &["しょうきょ", "けす", "くりあ", "clear", "delete"],
    },
    CommandEntry {
        id: CommandId::InsertRows,
        name: "行を挿入",
        category: "行と列",
        shortcut: None,
        aliases: &["ぎょうをそうにゅう", "ぎょうついか", "insert row"],
    },
    CommandEntry {
        id: CommandId::DeleteRows,
        name: "行を削除",
        category: "行と列",
        shortcut: None,
        aliases: &["ぎょうをさくじょ", "delete row"],
    },
    CommandEntry {
        id: CommandId::InsertCols,
        name: "列を挿入",
        category: "行と列",
        shortcut: None,
        aliases: &["れつをそうにゅう", "れつついか", "insert col"],
    },
    CommandEntry {
        id: CommandId::DeleteCols,
        name: "列を削除",
        category: "行と列",
        shortcut: None,
        aliases: &["れつをさくじょ", "delete col"],
    },
    CommandEntry {
        id: CommandId::HideRows,
        name: "行を隠す",
        category: "表示",
        shortcut: None,
        aliases: &["ぎょうをかくす", "ひひょうじ", "かくす", "hide row"],
    },
    CommandEntry {
        id: CommandId::ShowRows,
        name: "隠した行を再び表示",
        category: "表示",
        shortcut: None,
        aliases: &["ぎょうをひょうじ", "さいひょうじ", "unhide row"],
    },
    CommandEntry {
        id: CommandId::HideCols,
        name: "列を隠す",
        category: "表示",
        shortcut: None,
        aliases: &["れつをかくす", "ひひょうじ", "かくす", "hide column"],
    },
    CommandEntry {
        id: CommandId::ShowCols,
        name: "隠した列を再び表示",
        category: "表示",
        shortcut: None,
        aliases: &["れつをひょうじ", "さいひょうじ", "unhide column"],
    },
    CommandEntry {
        id: CommandId::EditNote,
        name: "コメントを付ける・直す",
        category: "コメント",
        shortcut: Some("Shift+F2"),
        aliases: &["こめんと", "めも", "ちゅうしゃく", "comment", "note"],
    },
    CommandEntry {
        id: CommandId::DeleteNote,
        name: "コメントを消す",
        category: "コメント",
        shortcut: None,
        aliases: &["こめんとをけす", "めもをけす", "さくじょ", "delete comment"],
    },
    CommandEntry {
        id: CommandId::ShowNotes,
        name: "コメントの一覧",
        category: "コメント",
        shortcut: None,
        aliases: &["こめんといちらん", "めも", "comments"],
    },
    CommandEntry {
        id: CommandId::AddName,
        name: "選んだ範囲に名前を付ける",
        category: "名前",
        shortcut: None,
        aliases: &["なまえをつける", "なまえのていぎ", "はんいのなまえ", "define name"],
    },
    CommandEntry {
        id: CommandId::ShowNames,
        name: "名前の管理",
        category: "名前",
        shortcut: Some("Ctrl+F3"),
        aliases: &["なまえのかんり", "なまえいちらん", "name manager"],
    },
    CommandEntry {
        id: CommandId::InsertPicture,
        name: "画像を追加",
        category: "図表",
        shortcut: None,
        aliases: &["がぞう", "しゃしん", "え", "image", "picture", "photo"],
    },
    CommandEntry {
        id: CommandId::InsertShape(ShapeKind::Rect),
        name: "四角を追加",
        category: "図表",
        shortcut: None,
        aliases: &["ずけい", "しかく", "rectangle", "shape"],
    },
    CommandEntry {
        id: CommandId::InsertShape(ShapeKind::Rounded),
        name: "角丸の四角を追加",
        category: "図表",
        shortcut: None,
        aliases: &["ずけい", "かどまる", "rounded", "shape"],
    },
    CommandEntry {
        id: CommandId::InsertShape(ShapeKind::Ellipse),
        name: "楕円を追加",
        category: "図表",
        shortcut: None,
        aliases: &["ずけい", "だえん", "まる", "ellipse", "circle", "shape"],
    },
    CommandEntry {
        id: CommandId::InsertShape(ShapeKind::Line),
        name: "線を追加",
        category: "図表",
        shortcut: None,
        aliases: &["ずけい", "せん", "ちょくせん", "line", "shape"],
    },
    CommandEntry {
        id: CommandId::InsertShape(ShapeKind::Arrow),
        name: "矢印を追加",
        category: "図表",
        shortcut: None,
        aliases: &["ずけい", "やじるし", "arrow", "shape"],
    },
    CommandEntry {
        id: CommandId::InsertShape(ShapeKind::TextBox),
        name: "文字の箱を追加",
        category: "図表",
        shortcut: None,
        aliases: &["ずけい", "もじのはこ", "てきすとぼっくす", "text box", "shape"],
    },
    CommandEntry {
        id: CommandId::Print,
        name: "印刷・PDF に保存",
        category: "ファイル",
        shortcut: Some("Ctrl+P"),
        aliases: &["いんさつ", "ぴーでぃーえふ", "いんさつぷれびゅー", "print", "pdf"],
    },
    CommandEntry {
        id: CommandId::MakeTable,
        name: "テーブルにする・テーブルの設定",
        category: "データ",
        shortcut: Some("Ctrl+T"),
        aliases: &["てーぶる", "ひょうにする", "しま", "しゅうけいぎょう", "table"],
    },
    CommandEntry {
        id: CommandId::MakePivot,
        name: "ピボットテーブルを作る・設定",
        category: "データ",
        shortcut: None,
        aliases: &["ぴぼっと", "くろすしゅうけい", "しゅうけい", "pivot"],
    },
    CommandEntry {
        id: CommandId::RefreshPivot,
        name: "ピボットテーブルを更新",
        category: "データ",
        shortcut: Some("Alt+F5"),
        aliases: &["ぴぼっと", "こうしん", "pivot", "refresh"],
    },
    CommandEntry {
        id: CommandId::OpenConditions,
        name: "条件付き書式",
        category: "データ",
        shortcut: None,
        aliases: &[
            "じょうけんつきしょしき",
            "からーすけーる",
            "でーたばー",
            "いろわけ",
            "conditional",
        ],
    },
    CommandEntry {
        id: CommandId::OpenValidation,
        name: "入力規則",
        category: "データ",
        shortcut: None,
        aliases: &["にゅうりょくきそく", "どろっぷだうん", "りすと", "いちらん", "validation"],
    },
    CommandEntry {
        id: CommandId::OpenList,
        name: "候補から選ぶ",
        category: "データ",
        shortcut: Some("Alt+↓"),
        aliases: &["こうほ", "りすと", "いちらん", "どろっぷだうん", "list"],
    },
    CommandEntry {
        id: CommandId::KindDate,
        name: "この列に日付を打つ",
        category: "データ",
        shortcut: None,
        aliases: &["ひづけ", "れつのかた", "にちじ", "date"],
    },
    CommandEntry {
        id: CommandId::KindText,
        name: "この列に文字を打つ",
        category: "データ",
        shortcut: None,
        aliases: &["もじ", "れつのかた", "ぜろ", "text"],
    },
    CommandEntry {
        id: CommandId::KindNumber,
        name: "この列に数を打つ",
        category: "データ",
        shortcut: None,
        aliases: &["かず", "すうち", "れつのかた", "number"],
    },
    CommandEntry {
        id: CommandId::KindAuto,
        name: "この列に打つものを自動に戻す",
        category: "データ",
        shortcut: None,
        aliases: &["じどう", "れつのかた", "auto"],
    },
    CommandEntry {
        id: CommandId::ChartColumn,
        name: "縦棒グラフを追加",
        category: "グラフ",
        shortcut: None,
        aliases: &["たてぼう", "ぼうぐらふ", "ぐらふ", "chart", "column"],
    },
    CommandEntry {
        id: CommandId::ChartBar,
        name: "横棒グラフを追加",
        category: "グラフ",
        shortcut: None,
        aliases: &["よこぼう", "ぼうぐらふ", "ぐらふ", "chart", "bar"],
    },
    CommandEntry {
        id: CommandId::ChartLine,
        name: "折れ線グラフを追加",
        category: "グラフ",
        shortcut: None,
        aliases: &["おれせん", "ぐらふ", "chart", "line"],
    },
    CommandEntry {
        id: CommandId::ChartPie,
        name: "円グラフを追加",
        category: "グラフ",
        shortcut: None,
        aliases: &["えんぐらふ", "ぐらふ", "chart", "pie"],
    },
    CommandEntry {
        id: CommandId::ChartScatter,
        name: "散布図を追加",
        category: "グラフ",
        shortcut: None,
        aliases: &["さんぷず", "ぐらふ", "chart", "scatter"],
    },
    CommandEntry {
        id: CommandId::OpenCsv,
        name: "CSV の文字コードと区切り",
        category: "ファイル",
        shortcut: None,
        aliases: &["もじこーど", "もじばけ", "くぎり", "しふとじす", "csv", "encoding"],
    },
    CommandEntry {
        id: CommandId::AddSheet,
        name: "シートを追加",
        category: "シート",
        shortcut: None,
        aliases: &["しーとついか", "あたらしいしーと", "sheet"],
    },
    CommandEntry {
        id: CommandId::NewBook,
        name: "新規ブック",
        category: "ファイル",
        shortcut: Some("Ctrl+N"),
        aliases: &["しんき", "あたらしいぶっく", "new"],
    },
    CommandEntry {
        id: CommandId::OpenBook,
        name: "ファイルを開く",
        category: "ファイル",
        shortcut: Some("Ctrl+O"),
        aliases: &["ひらく", "ふぁいる", "open"],
    },
    CommandEntry {
        id: CommandId::SaveBook,
        name: "保存",
        category: "ファイル",
        shortcut: Some("Ctrl+S"),
        aliases: &["ほぞん", "うわがき", "save"],
    },
    CommandEntry {
        id: CommandId::SaveBookAs,
        name: "名前を付けて保存",
        category: "ファイル",
        shortcut: Some("Ctrl+Shift+S"),
        aliases: &["なまえをつけてほぞん", "べつめいほぞん", "save as"],
    },
    CommandEntry {
        id: CommandId::OpenSettings,
        name: "設定を開く",
        category: "アプリ",
        shortcut: None,
        aliases: &["せってい", "てーま", "だーく", "がらす", "settings"],
    },
];

/// いまそのコマンドが使えない理由を返す。使えるなら `None`。
pub fn disabled_reason(id: CommandId, ctx: &CommandContext) -> Option<String> {
    if ctx.is_busy
        && !matches!(
            id,
            CommandId::OpenFind
                | CommandId::OpenReplace
                | CommandId::OpenSettings
                | CommandId::OpenFormat
        )
    {
        return Some("ファイルの読み書きが終わるまでお待ちください".to_owned());
    }
    match id {
        CommandId::Undo if !ctx.can_undo => Some("元に戻せる操作がありません".to_owned()),
        CommandId::Redo if !ctx.can_redo => Some("やり直せる操作がありません".to_owned()),
        CommandId::MergeCells if ctx.selection_single => {
            Some("2つ以上のセルを選んでください".to_owned())
        }
        CommandId::UnmergeCells if !ctx.has_merge_in_selection => {
            Some("選択範囲に結合セルがありません".to_owned())
        }
        CommandId::ClearFilter if !ctx.has_filter => {
            Some("フィルターが設定されていません".to_owned())
        }
        CommandId::OpenCsv if !ctx.is_csv => Some("CSV のブックで使えます".to_owned()),
        CommandId::OpenList if !ctx.has_list => {
            Some("このセルには、選べる候補がありません".to_owned())
        }
        CommandId::Unfreeze if ctx.frozen.is_empty() => Some("枠は固定されていません".to_owned()),
        CommandId::FreezeAtActive if ctx.active_cell == Pos::new(1, 1) => {
            Some("A1 より右または下のセルを選んでください".to_owned())
        }
        _ => None,
    }
}

/// カタカナをひらがなへ、全角英数を半角小文字へそろえて比較しやすくする。
pub fn normalize_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        if (0x30A1..=0x30F6).contains(&code)
            && let Some(hira) = char::from_u32(code - 0x60)
        {
            out.push(hira);
            continue;
        }
        if (0xFF01..=0xFF5E).contains(&code)
            && let Some(ascii) = char::from_u32(code - 0xFEE0)
        {
            out.push(ascii.to_ascii_lowercase());
            continue;
        }
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

/// コマンドを名前・ひらがな・別名・ショートカットで絞り込み、関連度順に返す。
pub fn search_commands(query: &str, ctx: &CommandContext) -> Vec<CommandMatch> {
    let norm = normalize_query(query.trim());
    let terms: Vec<&str> = norm.split_whitespace().collect();

    if terms.is_empty() {
        return ALL_COMMANDS
            .iter()
            .map(|entry| CommandMatch { entry, disabled_reason: disabled_reason(entry.id, ctx) })
            .collect();
    }

    let mut scored: Vec<(u8, usize, CommandMatch)> = Vec::new();
    for (idx, entry) in ALL_COMMANDS.iter().enumerate() {
        let name_norm = normalize_query(entry.name);
        let cat_norm = normalize_query(entry.category);
        let sc_norm = entry.shortcut.map(normalize_query).unwrap_or_default();
        let alias_norms: Vec<String> = entry.aliases.iter().map(|a| normalize_query(a)).collect();

        let mut best_rank = 0u8;
        let all_match = terms.iter().all(|term| {
            if name_norm.starts_with(term) || alias_norms.iter().any(|a| a.starts_with(term)) {
                best_rank = best_rank.max(3);
                true
            } else if name_norm.contains(term) || alias_norms.iter().any(|a| a.contains(term)) {
                best_rank = best_rank.max(2);
                true
            } else if cat_norm.contains(term) || sc_norm.contains(term) {
                best_rank = best_rank.max(1);
                true
            } else {
                false
            }
        });
        if all_match {
            scored.push((
                best_rank,
                idx,
                CommandMatch { entry, disabled_reason: disabled_reason(entry.id, ctx) },
            ));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, m)| m).collect()
}

/// コマンド検索パレットの状態（GPUI 非依存）。
#[derive(Clone, Debug, Default)]
pub struct PaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
}

impl PaletteState {
    pub fn open_fresh(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.selected = 0;
    }

    pub fn move_selection(&mut self, delta: i32, len: usize) {
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as i64 + i64::from(delta)).rem_euclid(len as i64) as usize;
        self.selected = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_by_hiragana_katakana_alias_and_shortcut() {
        let ctx = CommandContext {
            can_undo: false,
            selection_single: true,
            active_cell: Pos::new(1, 1),
            ..Default::default()
        };

        // ひらがな「ふとじ」→「太字」（Ctrl+B）
        let bold = search_commands("ふとじ", &ctx);
        assert_eq!(bold.first().map(|m| m.entry.id), Some(CommandId::ToggleBold));
        assert_eq!(bold[0].entry.shortcut, Some("Ctrl+B"));

        // カタカナ「フィルター」でもひらがな「しぼりこみ」でも見つかる。
        assert!(
            search_commands("フィルター", &ctx)
                .iter()
                .any(|m| m.entry.id == CommandId::ToggleFilter)
        );
        assert!(
            search_commands("しぼりこみ", &ctx)
                .iter()
                .any(|m| m.entry.id == CommandId::ToggleFilter)
        );

        // ショートカット文字でも見つかる。
        assert!(
            search_commands("ctrl+h", &ctx).iter().any(|m| m.entry.id == CommandId::OpenReplace)
        );

        // 使えない操作には理由が付く。
        let undo = search_commands("もとにもどす", &ctx);
        assert_eq!(undo[0].entry.id, CommandId::Undo);
        assert!(undo[0].disabled_reason.as_deref().is_some_and(|r| r.contains("ありません")));

        let merge = search_commands("せるをけつごう", &ctx);
        assert_eq!(merge[0].entry.id, CommandId::MergeCells);
        assert!(merge[0].disabled_reason.as_deref().is_some_and(|r| r.contains("2つ以上")));
    }

    #[test]
    fn palette_selection_wraps_safely() {
        let mut pal = PaletteState::default();
        pal.open_fresh();
        assert!(pal.open);
        pal.move_selection(-1, 5);
        assert_eq!(pal.selected, 4);
        pal.move_selection(1, 5);
        assert_eq!(pal.selected, 0);
        pal.move_selection(1, 0);
        assert_eq!(pal.selected, 0);
    }
}
