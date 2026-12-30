//! M4 の状態機械（並べ替え・結合確認・フィルター・検索と置換・隠れ行キャッシュ）。
//! すべて GPUI に依存せず、単体テストで直接検証できる。

use std::collections::BTreeSet;

use rust_crisp_sheet_core::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use rust_crisp_sheet_core::{Area, Book, Value, filter, find, sort};

use crate::grid::geometry::HiddenIndex;

/// フィルターの隠れた行を同期計算する行数の上限。これを超える表は裏スレッドで計算する。
pub const SYNC_FILTER_ROWS: u32 = 10_000;

/// 見出しの推測で、1行目の下に調べる行数。
const HEADER_PROBE_ROWS: u32 = 10;

/// 操作盤の中で開く、細かい設定の種類。同時に1つだけ開く。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidePanel {
    Sort,
    Filter,
    FindReplace,
    Conditions,
    Validation,
    Chart,
    /// CSV の文字コードと区切り。
    Csv,
}

/// 隠れた行キャッシュの鍵。ブック・シート・版が一致する間は再計算しない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HiddenRowsKey {
    pub doc_id: u64,
    pub sheet: usize,
    pub revision: u64,
}

/// フィルターによる隠れた行のキャッシュ。版と条件が同じ間は使い回す。
#[derive(Clone, Debug, Default)]
pub struct HiddenRowsCache {
    key: Option<HiddenRowsKey>,
    pub index: HiddenIndex,
    pub computing: bool,
}

impl HiddenRowsCache {
    pub fn needs_update(&self, key: HiddenRowsKey) -> bool {
        self.key != Some(key)
    }

    pub fn set_ready(&mut self, key: HiddenRowsKey, hidden: BTreeSet<u32>) {
        self.key = Some(key);
        self.index = HiddenIndex::from_set(hidden);
        self.computing = false;
    }

    pub fn begin_async(&mut self, key: HiddenRowsKey) {
        self.key = Some(key);
        self.computing = true;
    }

    pub fn apply_async(&mut self, key: HiddenRowsKey, hidden: BTreeSet<u32>) -> bool {
        if self.key != Some(key) {
            return false;
        }
        self.index = HiddenIndex::from_set(hidden);
        self.computing = false;
        true
    }

    pub fn invalidate(&mut self) {
        self.key = None;
        self.computing = false;
    }
}

/// 1セルだけ選んでいるときに、周囲に連続しているデータ表の範囲を推測する。
/// 100万行あっても使用範囲しか見ない。
pub fn detect_table_area(book: &Book, sheet: usize, selection: Area) -> Area {
    if selection.first != selection.last {
        return selection;
    }
    let anchor = selection.first;
    if let Some(table) = book.table_at(sheet, anchor) {
        return table.filter_area();
    }
    let (used_rows, used_cols) = book.size(sheet);
    if used_rows == 0 || used_cols == 0 || anchor.row > used_rows || anchor.column > used_cols {
        return selection;
    }
    let has_data = |r: u32, c: u32| {
        if r == 0 || c == 0 || r > used_rows || c > used_cols {
            return false;
        }
        book.value(sheet, Pos::new(r, c)) != Value::Empty
    };
    if !has_data(anchor.row, anchor.column) {
        return selection;
    }

    let mut c1 = anchor.column;
    while c1 > 1 && has_data(anchor.row, c1 - 1) {
        c1 -= 1;
    }
    let mut c2 = anchor.column;
    while c2 < used_cols && has_data(anchor.row, c2 + 1) {
        c2 += 1;
    }

    // 見つかった列帯に値がある行を上下へ広げる（使用行のみ走査）。
    let mut non_empty_rows: BTreeSet<u32> = BTreeSet::new();
    book.visit_rows(sheet, |row, used| {
        if used.iter().any(|u| (c1..=c2).contains(&u.column)) {
            non_empty_rows.insert(row);
        }
        true
    });

    let mut r1 = anchor.row;
    while r1 > 1 && non_empty_rows.contains(&(r1 - 1)) {
        r1 -= 1;
    }
    let mut r2 = anchor.row;
    while r2 < used_rows && non_empty_rows.contains(&(r2 + 1)) {
        r2 += 1;
    }

    // 上端行で見つかった列がさらに広がっていれば合わせる。
    while c1 > 1 && has_data(r1, c1 - 1) {
        c1 -= 1;
    }
    while c2 < used_cols && has_data(r1, c2 + 1) {
        c2 += 1;
    }

    Area { first: Pos::new(r1, c1), last: Pos::new(r2, c2) }
}

/// 先頭行が見出しかどうかを推測する。
/// - 1行しかない場合は `false`
/// - 1行目に文字があり、その下の数行のどこかに数値・真偽値があるなら `true`
/// - 1行目に太字または塗りが付いていて、2行目と異なるなら `true`
pub fn infer_has_header(book: &Book, sheet: usize, area: Area) -> bool {
    if area.first.row >= area.last.row {
        return false;
    }
    let (used_rows, used_cols) = book.size(sheet);
    let r1 = area.first.row;
    let r2 = r1 + 1;
    if r1 > used_rows {
        return false;
    }
    let c1 = area.first.column;
    let c2 = area.last.column.min(used_cols.max(c1)).min(c1.saturating_add(64));
    let style_sheet = book.style(sheet);

    let mut r1_text = 0usize;
    let mut r1_num_or_bool = 0usize;
    let mut body_num_or_bool = 0usize;
    let mut style_diff = false;

    for col in c1..=c2 {
        match book.value(sheet, Pos::new(r1, col)) {
            Value::Text(s) if !s.is_empty() => r1_text += 1,
            Value::Number(_) | Value::Bool(_) => r1_num_or_bool += 1,
            _ => {}
        }
        // 2行目だけが空白や結合のこともあるため、下の数行を見る。
        let last = area.last.row.min(r2.saturating_add(HEADER_PROBE_ROWS - 1));
        if (r2..=last).any(|row| {
            matches!(book.value(sheet, Pos::new(row, col)), Value::Number(_) | Value::Bool(_))
        }) {
            body_num_or_bool += 1;
        }
        let s1 = style_sheet.get(Pos::new(r1, col));
        let s2 = style_sheet.get(Pos::new(r2, col));
        if (s1.bold && !s2.bold) || (s1.fill.is_some() && s1.fill != s2.fill) {
            style_diff = true;
        }
    }

    if style_diff && r1_text > 0 {
        return true;
    }
    r1_text > 0 && r1_num_or_bool == 0 && body_num_or_bool > 0
}

/// 並べ替えポップアップの状態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortPanelState {
    pub area: Area,
    pub has_header: bool,
    pub case_sensitive: bool,
    pub keys: Vec<sort::Key>,
    /// 並べると分かれる結合と、それを調べたときの設定（N6：並べる前に見せる）。
    pub breaks: Option<SortBreaks>,
}

/// 並べ替えで分かれる結合。設定を変えたら、調べ直すまで使わない。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SortBreaks {
    pub merges: Vec<Area>,
    pub keys: Vec<sort::Key>,
    pub has_header: bool,
    pub case_sensitive: bool,
}

impl SortPanelState {
    pub fn from_selection(book: &Book, sheet: usize, selection: Area, active: Pos) -> Self {
        let area = detect_table_area(book, sheet, selection);
        let has_header = infer_has_header(book, sheet, area);
        let default_col = active.column.clamp(area.first.column, area.last.column);
        Self {
            area,
            has_header,
            case_sensitive: false,
            keys: vec![sort::Key { column: default_col, order: sort::Order::Ascending }],
            breaks: None,
        }
    }

    /// 今の設定で並べると分かれる結合。まだ調べていなければ空。
    pub fn broken_merges(&self) -> &[Area] {
        match &self.breaks {
            Some(found)
                if found.keys == self.keys
                    && found.has_header == self.has_header
                    && found.case_sensitive == self.case_sensitive =>
            {
                &found.merges
            }
            _ => &[],
        }
    }

    pub fn add_key(&mut self) {
        let next_col = (self.area.first.column..=self.area.last.column)
            .find(|c| !self.keys.iter().any(|k| k.column == *c))
            .unwrap_or(self.area.first.column);
        self.keys.push(sort::Key { column: next_col, order: sort::Order::Ascending });
    }

    pub fn remove_key(&mut self, index: usize) {
        if self.keys.len() > 1 && index < self.keys.len() {
            self.keys.remove(index);
        }
    }

    pub fn toggle_order(&mut self, index: usize) {
        if let Some(key) = self.keys.get_mut(index) {
            key.order = match key.order {
                sort::Order::Ascending => sort::Order::Descending,
                sort::Order::Descending => sort::Order::Ascending,
            };
        }
    }

    pub fn cycle_column(&mut self, index: usize, delta: i32) {
        let Some(key) = self.keys.get_mut(index) else { return };
        let span = self.area.last.column.saturating_sub(self.area.first.column).saturating_add(1);
        if span == 0 {
            return;
        }
        let offset = i64::from(key.column.saturating_sub(self.area.first.column));
        let next = (offset + i64::from(delta)).rem_euclid(i64::from(span)) as u32;
        key.column = self.area.first.column + next;
    }

    pub fn options(&self) -> sort::Options {
        sort::Options { has_header: self.has_header, case_sensitive: self.case_sensitive }
    }
}

/// 結合の確認状態（P8：「選択範囲内で中央」を先に勧め、消えるセルがあれば数を示す）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergePromptState {
    pub area: Area,
    /// 左上以外のセルで中身が消えてしまう数。
    pub values_to_clear: usize,
    /// 既存の結合と重なっている場合の理由。
    pub overlap_reason: Option<String>,
}

/// フィルターポップアップのタブ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterTab {
    Values,
    Condition,
}

/// 条件タブの種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterCondKind {
    None,
    Blank,
    NotBlank,
    Number,
    Text,
    TopBottom,
}

/// フィルターポップアップの状態。
#[derive(Clone, Debug, PartialEq)]
pub struct FilterPanelState {
    pub sheet: usize,
    pub column: u32,
    pub area: Area,
    pub tab: FilterTab,
    pub values: Vec<filter::ValueCount>,
    pub selected: BTreeSet<String>,
    pub search: String,
    pub cond_kind: FilterCondKind,
    pub num_op: filter::NumberOp,
    pub num_val: String,
    pub num_second: bool,
    pub num_join: filter::Join,
    pub num_op2: filter::NumberOp,
    pub num_val2: String,
    pub text_op: filter::TextOp,
    pub text_val: String,
    pub top_is_top: bool,
    pub top_count: String,
    pub top_percent: bool,
    pub error: Option<String>,
}

impl FilterPanelState {
    pub fn from_filter(book: &Book, sheet: usize, f: &filter::Filter, column: u32) -> Self {
        let values = f.column_values(book, sheet, column);
        let all_texts: BTreeSet<String> = values.iter().map(|v| v.text.clone()).collect();
        let mut state = Self {
            sheet,
            column,
            area: f.area(),
            tab: FilterTab::Values,
            values,
            selected: all_texts,
            search: String::new(),
            cond_kind: FilterCondKind::None,
            num_op: filter::NumberOp::GreaterOrEqual,
            num_val: String::new(),
            num_second: false,
            num_join: filter::Join::And,
            num_op2: filter::NumberOp::LessOrEqual,
            num_val2: String::new(),
            text_op: filter::TextOp::Contains,
            text_val: String::new(),
            top_is_top: true,
            top_count: "10".to_owned(),
            top_percent: false,
            error: None,
        };
        if let Some(cond) = f.condition(column) {
            match cond {
                filter::Condition::Values(allowed) => {
                    state.tab = FilterTab::Values;
                    state.selected = allowed.clone();
                }
                filter::Condition::Blank => {
                    state.tab = FilterTab::Condition;
                    state.cond_kind = FilterCondKind::Blank;
                }
                filter::Condition::NotBlank => {
                    state.tab = FilterTab::Condition;
                    state.cond_kind = FilterCondKind::NotBlank;
                }
                filter::Condition::Custom { first, second } => {
                    state.tab = FilterTab::Condition;
                    match first {
                        filter::Rule::Number(op, n) => {
                            state.cond_kind = FilterCondKind::Number;
                            state.num_op = *op;
                            state.num_val = n.to_string();
                            if let Some((join, filter::Rule::Number(op2, n2))) = second {
                                state.num_second = true;
                                state.num_join = *join;
                                state.num_op2 = *op2;
                                state.num_val2 = n2.to_string();
                            }
                        }
                        filter::Rule::Text(op, s) => {
                            state.cond_kind = FilterCondKind::Text;
                            state.text_op = *op;
                            state.text_val = s.clone();
                        }
                    }
                }
                filter::Condition::TopBottom { top, count, percent } => {
                    state.tab = FilterTab::Condition;
                    state.cond_kind = FilterCondKind::TopBottom;
                    state.top_is_top = *top;
                    state.top_count = count.to_string();
                    state.top_percent = *percent;
                }
            }
        }
        state
    }

    /// 検索欄で絞り込んだ値一覧を返す。
    pub fn visible_values(&self) -> Vec<&filter::ValueCount> {
        let q = self.search.trim().to_lowercase();
        if q.is_empty() {
            return self.values.iter().collect();
        }
        self.values
            .iter()
            .filter(|v| {
                let label = if v.text.is_empty() { "(空白)" } else { v.text.as_str() };
                label.to_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn all_visible_selected(&self) -> bool {
        let vis = self.visible_values();
        !vis.is_empty() && vis.iter().all(|v| self.selected.contains(&v.text))
    }

    pub fn toggle_select_all_visible(&mut self) {
        let targets: Vec<String> =
            self.visible_values().into_iter().map(|v| v.text.clone()).collect();
        if self.all_visible_selected() {
            for t in targets {
                self.selected.remove(&t);
            }
        } else {
            for t in targets {
                self.selected.insert(t);
            }
        }
    }

    pub fn toggle_value(&mut self, text: &str) {
        if !self.selected.remove(text) {
            self.selected.insert(text.to_owned());
        }
    }

    /// 現在の設定から `filter::Condition` を組み立てる。条件なし（全表示）なら `Ok(None)`。
    pub fn build_condition(&self) -> Result<Option<filter::Condition>, String> {
        match self.tab {
            FilterTab::Values => {
                let all_selected = self.values.iter().all(|v| self.selected.contains(&v.text));
                if all_selected {
                    Ok(None)
                } else {
                    Ok(Some(filter::Condition::Values(self.selected.clone())))
                }
            }
            FilterTab::Condition => match self.cond_kind {
                FilterCondKind::None => Ok(None),
                FilterCondKind::Blank => Ok(Some(filter::Condition::Blank)),
                FilterCondKind::NotBlank => Ok(Some(filter::Condition::NotBlank)),
                FilterCondKind::Number => {
                    let v1: f64 = self
                        .num_val
                        .trim()
                        .parse()
                        .map_err(|_| "比較する数値を入力してください".to_owned())?;
                    if !v1.is_finite() {
                        return Err("有効な数値を入力してください".to_owned());
                    }
                    let second = if self.num_second {
                        let v2: f64 = self
                            .num_val2
                            .trim()
                            .parse()
                            .map_err(|_| "2つ目の数値を入力してください".to_owned())?;
                        if !v2.is_finite() {
                            return Err("2つ目に有効な数値を入力してください".to_owned());
                        }
                        Some((self.num_join, filter::Rule::Number(self.num_op2, v2)))
                    } else {
                        None
                    };
                    Ok(Some(filter::Condition::Custom {
                        first: filter::Rule::Number(self.num_op, v1),
                        second,
                    }))
                }
                FilterCondKind::Text => Ok(Some(filter::Condition::Custom {
                    first: filter::Rule::Text(self.text_op, self.text_val.clone()),
                    second: None,
                })),
                FilterCondKind::TopBottom => {
                    let count: usize = self
                        .top_count
                        .trim()
                        .parse()
                        .map_err(|_| "件数には 1 以上の整数を入力してください".to_owned())?;
                    if count == 0 {
                        return Err("件数には 1 以上の整数を入力してください".to_owned());
                    }
                    Ok(Some(filter::Condition::TopBottom {
                        top: self.top_is_top,
                        count,
                        percent: self.top_percent,
                    }))
                }
            },
        }
    }
}

/// 検索と置換の対象範囲。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FindScopeKind {
    Area,
    #[default]
    Sheet,
    Book,
}

/// 検索と置換の状態（GPUI 非依存）。
#[derive(Clone, Debug, Default)]
pub struct FindReplaceState {
    pub replace_mode: bool,
    pub query: String,
    pub replacement: String,
    pub scope: FindScopeKind,
    /// 「選択範囲」モードのときに固定する範囲。
    pub fixed_area: Option<Area>,
    pub options: find::Options,
    pub matches: Vec<find::Match>,
    pub current: Option<usize>,
    pub status: Option<String>,
}

impl FindReplaceState {
    pub fn find_scope(&self, active_sheet: usize, selection: Area) -> find::Scope {
        match self.scope {
            FindScopeKind::Area => find::Scope::Area {
                sheet: active_sheet,
                area: self.fixed_area.unwrap_or(selection),
            },
            FindScopeKind::Sheet => find::Scope::Sheet(active_sheet),
            FindScopeKind::Book => find::Scope::Book,
        }
    }

    /// 一致一覧を更新し、現在位置に最も近い一致を選ぶ。
    pub fn refresh(&mut self, book: &Book, active_sheet: usize, selection: Area, active_cell: Pos) {
        if self.query.is_empty() {
            self.matches.clear();
            self.current = None;
            return;
        }
        let scope = self.find_scope(active_sheet, selection);
        self.matches = find::find_all(book, scope, &self.query, self.options);
        if self.matches.is_empty() {
            self.current = None;
        } else {
            let idx = self
                .matches
                .iter()
                .position(|m| (m.sheet, m.at) >= (active_sheet, active_cell))
                .unwrap_or(0);
            self.current = Some(idx);
        }
    }

    pub fn current_match(&self) -> Option<&find::Match> {
        self.current.and_then(|i| self.matches.get(i))
    }

    /// 次の一致へ進み、移動先を返す。
    pub fn step_next(
        &mut self,
        book: &Book,
        active_sheet: usize,
        selection: Area,
        active_cell: Pos,
    ) -> Option<find::Match> {
        if self.query.is_empty() {
            self.matches.clear();
            self.current = None;
            return None;
        }
        let scope = self.find_scope(active_sheet, selection);
        self.matches = find::find_all(book, scope, &self.query, self.options);
        if self.matches.is_empty() {
            self.current = None;
            return None;
        }
        let idx = self.matches.partition_point(|m| (m.sheet, m.at) <= (active_sheet, active_cell));
        let next = if idx < self.matches.len() { idx } else { 0 };
        self.current = Some(next);
        self.matches.get(next).cloned()
    }

    /// 前の一致へ戻り、移動先を返す。
    pub fn step_prev(
        &mut self,
        book: &Book,
        active_sheet: usize,
        selection: Area,
        active_cell: Pos,
    ) -> Option<find::Match> {
        if self.query.is_empty() {
            self.matches.clear();
            self.current = None;
            return None;
        }
        let scope = self.find_scope(active_sheet, selection);
        self.matches = find::find_all(book, scope, &self.query, self.options);
        if self.matches.is_empty() {
            self.current = None;
            return None;
        }
        let idx = self.matches.partition_point(|m| (m.sheet, m.at) < (active_sheet, active_cell));
        let prev = if idx > 0 { idx - 1 } else { self.matches.len() - 1 };
        self.current = Some(prev);
        self.matches.get(prev).cloned()
    }

    pub fn count_label(&self) -> String {
        if self.query.is_empty() {
            String::new()
        } else if self.matches.is_empty() {
            "見つかりませんでした".to_owned()
        } else {
            let cur = self.current.map_or(1, |i| i + 1);
            format!("{cur} / {} 件", self.matches.len())
        }
    }
}

/// 選択範囲のセルに表示形式を当てるための変更一覧を作る。
/// 100万行の全列選択でも、空セルを全部作らず使用範囲内だけを対象にする。
pub fn plan_number_format(
    book: &Book,
    sheet: usize,
    area: Area,
    format_str: Option<&str>,
) -> Vec<(Pos, rust_crisp_sheet_core::Cell)> {
    let (used_rows, used_cols) = book.size(sheet);
    let r1 = area.first.row.clamp(1, MAX_ROWS);
    let r2 = if area.last.row == MAX_ROWS {
        used_rows.max(r1)
    } else {
        area.last.row.clamp(r1, MAX_ROWS)
    };
    let c1 = area.first.column.clamp(1, MAX_COLUMNS);
    let c2 = if area.last.column == MAX_COLUMNS {
        used_cols.max(c1)
    } else {
        area.last.column.clamp(c1, MAX_COLUMNS)
    };
    let target_fmt = format_str.map(std::sync::Arc::<str>::from);
    let cell_count = u64::from(r2 - r1 + 1) * u64::from(c2 - c1 + 1);
    let mut writes = Vec::new();
    if cell_count <= 4_096 {
        for r in r1..=r2 {
            for c in c1..=c2 {
                let pos = Pos::new(r, c);
                let mut cell = book.cell(sheet, pos);
                if cell.format != target_fmt {
                    cell.format = target_fmt.clone();
                    writes.push((pos, cell));
                }
            }
        }
    } else {
        book.visit_rows(sheet, |row, used| {
            if row < r1 {
                return true;
            }
            if row > r2 {
                return false;
            }
            for item in used {
                if (c1..=c2).contains(&item.column) {
                    let mut cell = item.cell.clone();
                    if cell.format != target_fmt {
                        cell.format = target_fmt.clone();
                        writes.push((Pos::new(row, item.column), cell));
                    }
                }
            }
            true
        });
    }
    writes
}
