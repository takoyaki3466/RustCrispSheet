//! 表の画面の状態と操作。GPUI に依存せず、単体テスト・結合テストで直接検証できる。

use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;

use rust_crisp_sheet_core::address::{Axis, MAX_COLUMNS, Pos};
use rust_crisp_sheet_core::explain::{Explanation, explain};
use rust_crisp_sheet_core::{Area, Book, Cell, ChartId, Content, EditError, MoveError, Sizes};
use rust_crisp_sheet_io::csv::CsvStyle;
use rust_crisp_sheet_io::{Document as FileDocument, Watch};

use crate::files::same_file;
use crate::grid::batch::{
    MoveDir, SelectionSummary, collect_clear_cells_visible, ctrl_jump_visible,
    selection_summary_visible,
};
use crate::grid::commands::PaletteState;
pub use crate::grid::document::{
    CachedCell, CellKind, Document, Selection, SheetView, VisibleCache, cell_edit_text,
};
use crate::grid::figures::FigureMove;
use crate::grid::fill::{plan_autofill_visible, plan_fill_down_visible, plan_fill_right_visible};
use crate::grid::geometry::HiddenIndex;
use crate::grid::m4::{
    FilterPanelState, FindReplaceState, HiddenRowsCache, HiddenRowsKey, MergePromptState,
    SidePanel, SortPanelState,
};
use crate::grid::m5::{CheckPanel, ConditionPanel, FIELDS, GuessCache, Suggest, enter_text};
use crate::grid::m6::ChartBox;
use crate::grid::pointing::Pointing;
use crate::grid::style_ui::{
    next_visible_row, selection_extended_for_merges, selection_for_cell, step_arrow_target,
};
use crate::grid::tsv::{InternalClipboard, copy_area, copy_area_visible, plan_paste_visible};

/// 閉じる確認の対象。ブックは並び替えに強い `doc_id` で指す。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseTarget {
    Book(u64),
    Window,
}

/// 閉じる処理の次の1手。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// まだ変更のあるブックを保存する。
    SaveBook(u64),
    /// すべての保存が終わったので閉じる。
    Finish(CloseTarget),
}

/// 窓またはブックを閉じるときに、変更のあるブックを順に保存するための計画。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosePlan {
    pub target: CloseTarget,
    pub pending_save_ids: Vec<u64>,
}

impl ClosePlan {
    pub fn for_target(ws: &WorkspaceState, target: CloseTarget) -> Self {
        let pending_save_ids = match target {
            CloseTarget::Book(id) => {
                if ws.is_doc_dirty_by_id(id) {
                    vec![id]
                } else {
                    Vec::new()
                }
            }
            CloseTarget::Window => {
                ws.docs.iter().filter(|d| ws.is_doc_dirty_by_id(d.id)).map(|d| d.id).collect()
            }
        };
        Self { target, pending_save_ids }
    }

    pub fn on_saved(&mut self, doc_id: u64) {
        self.pending_save_ids.retain(|&id| id != doc_id);
    }

    pub fn next_action(&mut self, ws: &WorkspaceState) -> CloseAction {
        while let Some(&id) = self.pending_save_ids.first() {
            if ws.is_doc_dirty_by_id(id) {
                return CloseAction::SaveBook(id);
            }
            self.pending_save_ids.remove(0);
        }
        // 保存を待つ間に編集された分も取りこぼさない。
        self.pending_save_ids = Self::for_target(ws, self.target).pending_save_ids;
        match self.pending_save_ids.first() {
            Some(&id) => CloseAction::SaveBook(id),
            None => CloseAction::Finish(self.target),
        }
    }
}

/// 保存中で Book のロックを取れない間に確定された入力。保存完了後にまとめて反映する。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingCommit {
    pub doc_id: u64,
    pub sheet: usize,
    pub cell: Pos,
    pub text: String,
}

/// 操作の前に、裏の計算が終わるのを待つ長さの上限。
const BACKGROUND_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// 集計キャッシュの鍵。ブック・シート・選択範囲・版が一致すれば再計算しない。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SummaryKey {
    pub doc_id: u64,
    pub sheet: usize,
    pub area: Area,
    pub revision: u64,
}

/// 下の帯に出す集計の状態。計算中は前の値を残さない。
#[derive(Clone, Debug, Default, PartialEq)]
pub enum SummaryState {
    #[default]
    Empty,
    Computing,
    Ready(SelectionSummary),
}

/// セルの編集を始めた方法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    /// 選択中のセルで打ち始めた（上書き）。
    Overwrite,
    /// F2 またはダブルクリック（中身を編集）。
    InCell,
    /// 数式バーで編集。
    FormulaBar,
}

/// 編集中の中身。日本語変換中（`composing`）かどうかと、誤った数式の理由を持つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditState {
    pub doc_id: u64,
    pub sheet: usize,
    pub cell: Pos,
    pub origin: EditOrigin,
    pub text: String,
    pub composing: bool,
    pub error: Option<String>,
    /// 入力規則に合わないことを確かめた文字。もう一度確定すれば、そのまま入れる。
    pub warned: Option<String>,
    /// 表から入れて、まだ選び直せる参照。
    pub pointing: Option<Pointing>,
    /// 途中で、ほかのシートを見に行った。終わると元のシートへ戻る。
    pub peeking: bool,
}

/// 編集中に押されたキーの結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKeyOutcome {
    /// IME 変換中のため、セルの確定・移動をせず入力欄に任せる。
    IgnoredByIme,
    /// 確定して移動した。
    Committed,
    /// 数式が誤っているため、編集を続ける。
    InvalidFormula,
    /// 編集を取り消した。
    Cancelled,
    /// 編集中のカーソル移動など、入力欄に任せる。
    PassToInput,
}

/// 編集中に押されたキー。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKey {
    Enter { shift: bool },
    Tab { shift: bool },
    Escape,
    Arrow(MoveDir),
}

/// 下端の帯に出す知らせ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub message: String,
    pub is_error: bool,
}

/// 複数ブックをまとめて扱うワークスペース状態。
pub struct WorkspaceState {
    pub docs: Vec<Document>,
    pub active_doc: usize,
    next_id: u64,
    untitled_counter: usize,
    pub editing: Option<EditState>,
    /// 広い文章欄で編集しているか。編集が終われば `false` に戻る。
    pub writing: bool,
    pub pending_commits: Vec<PendingCommit>,
    pub clipboard: Option<InternalClipboard>,
    pub notice: Option<Notice>,
    summary_key: Option<SummaryKey>,
    pub summary_state: SummaryState,
    pub hidden_cache: HiddenRowsCache,
    pub side_panel: Option<SidePanel>,
    pub sort_panel: Option<SortPanelState>,
    pub filter_panel: Option<FilterPanelState>,
    pub find_replace: FindReplaceState,
    pub merge_prompt: Option<MergePromptState>,
    pub palette: PaletteState,
    /// 右側のポップアップの入力欄。意味はポップアップごとに決める。
    pub fields: [String; FIELDS],
    /// `fields` を入れ替えた。画面の入力欄に写したら `false` に戻す。
    pub fields_loaded: bool,
    pub condition_panel: Option<ConditionPanel>,
    pub check_panel: Option<CheckPanel>,
    pub csv_panel: Option<CsvPanel>,
    pub suggest: Option<Suggest>,
    pub(crate) guess_cache: RefCell<GuessCache>,
    pub selected_chart: Option<ChartId>,
    /// 動かしている間のグラフの場所。
    pub chart_preview: Option<(ChartId, ChartBox)>,
    pub chart_error: Option<String>,
    /// 選んでいる画像か図形の番号。グラフとは、同時に選ばない。
    pub selected_figure: Option<u32>,
    pub figure_preview: Option<FigureMove>,
    /// 直前に見ていたブックとシート。
    pub home: (u64, usize),
    /// 編集のために中止してよい、裏の控え。
    pub backup: Option<Arc<Watch>>,
    /// 編集のために止めてよい、裏の集計（ピボットテーブル）。
    pub summing: Arc<std::sync::atomic::AtomicBool>,
}

/// CSV の文字コードと区切りを選び直すポップアップ。
#[derive(Clone, Debug, PartialEq)]
pub struct CsvPanel {
    pub doc_id: u64,
    pub style: CsvStyle,
    /// 数えたときの表の番号と、保存で変わる行の数。`None` は、すべての行。
    pub changed: Option<(u64, Option<usize>)>,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceState {
    pub fn new() -> Self {
        let doc = Document::new(1, FileDocument::new(), 1);
        Self {
            docs: vec![doc],
            active_doc: 0,
            next_id: 2,
            untitled_counter: 1,
            editing: None,
            writing: false,
            pending_commits: Vec::new(),
            clipboard: None,
            notice: None,
            summary_key: None,
            summary_state: SummaryState::Empty,
            hidden_cache: HiddenRowsCache::default(),
            side_panel: None,
            sort_panel: None,
            filter_panel: None,
            find_replace: FindReplaceState::default(),
            merge_prompt: None,
            palette: PaletteState::default(),
            fields: Default::default(),
            fields_loaded: false,
            condition_panel: None,
            check_panel: None,
            csv_panel: None,
            suggest: None,
            guess_cache: RefCell::default(),
            selected_chart: None,
            chart_preview: None,
            chart_error: None,
            selected_figure: None,
            figure_preview: None,
            home: (0, 0),
            backup: None,
            summing: Arc::default(),
        }
    }

    pub fn doc(&self) -> &Document {
        &self.docs[self.active_doc]
    }

    pub fn doc_mut(&mut self) -> &mut Document {
        &mut self.docs[self.active_doc]
    }

    pub fn doc_index_by_id(&self, id: u64) -> Option<usize> {
        self.docs.iter().position(|d| d.id == id)
    }

    pub fn is_doc_dirty_by_id(&self, id: u64) -> bool {
        self.doc_index_by_id(id).is_some_and(|i| {
            self.docs[i].is_dirty() || self.pending_commits.iter().any(|p| p.doc_id == id)
        })
    }

    pub fn has_any_dirty(&self) -> bool {
        self.docs.iter().any(|d| self.is_doc_dirty_by_id(d.id))
    }

    pub fn set_error(&mut self, message: impl Into<String>) {
        self.notice = Some(Notice { message: message.into(), is_error: true });
    }

    pub fn set_info(&mut self, message: impl Into<String>) {
        self.notice = Some(Notice { message: message.into(), is_error: false });
    }

    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// 操作の前に未確定の編集を確定する（変換中を含む）。数式の誤りで確定できなければ操作を中止する。
    pub fn commit_before_action(&mut self) -> Result<(), EditError> {
        if let Some(edit) = &mut self.editing {
            edit.composing = false;
        }
        if self.editing.is_some()
            && let Err(msg) = self.commit_edit()
        {
            return Err(EditError::Formula { message: msg, position: None });
        }
        self.wait_for_background();
        if !self.pending_commits.is_empty()
            && let Err(msg) = self.flush_pending_commits()
        {
            return Err(EditError::Formula { message: msg, position: None });
        }
        Ok(())
    }

    /// 打っている内容を確定してから、ブックを変える。断られたら、その理由を返す。
    pub fn change_book<T>(
        &mut self,
        change: impl FnOnce(&mut Book) -> Result<T, EditError>,
    ) -> Result<T, String> {
        self.commit_before_action().map_err(|error| error.to_string())?;
        match self.doc_mut().write_book(change) {
            Some(done) => done.map_err(|error| error.to_string()),
            None => Err("保存中のため変更できません".to_owned()),
        }
    }

    /// 裏の計算（合計・隠れた行）がブックを使っている間だけ、短く待つ。
    /// 保存のように長くかかるときは、待つのをやめて呼び出し側に任せる。
    pub(crate) fn wait_for_background(&self) {
        // 控えは後で取り直せるので、編集を優先する。
        if self.doc().read_book(|_| ()).is_none() {
            self.summing.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(backup) = &self.backup {
                backup.cancel();
            }
        }
        let until = std::time::Instant::now() + BACKGROUND_WAIT;
        while self.doc().read_book(|_| ()).is_none() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    // ---- 隠れた行のキャッシュ ----

    pub fn hidden_rows_key(&self) -> HiddenRowsKey {
        let doc = self.doc();
        HiddenRowsKey { doc_id: doc.id, sheet: doc.active_sheet, revision: doc.current_revision() }
    }

    pub fn hidden_rows_needs_update(&self) -> bool {
        self.hidden_cache.needs_update(self.hidden_rows_key())
    }

    /// 現在シートの隠れた行の索引（キャッシュ済み）。
    pub fn hidden_index(&self) -> &HiddenIndex {
        &self.hidden_cache.index
    }

    /// `path` のファイルを開いているブック。
    pub fn doc_index_by_path(&self, path: &Path) -> Option<usize> {
        self.docs.iter().position(|d| d.path.as_deref().is_some_and(|p| same_file(p, path)))
    }

    /// 隠れた行を同期で更新する（小さい表・単体テスト・操作直前用）。
    pub fn ensure_hidden_rows_sync(&mut self) {
        let key = self.hidden_rows_key();
        if !self.hidden_cache.needs_update(key) && !self.hidden_cache.computing {
            return;
        }
        if let Some(hidden) = self.doc().read_book(|b| b.hidden_rows(key.sheet)) {
            self.hidden_cache.set_ready(key, hidden);
        }
    }

    pub fn begin_async_hidden_rows(&mut self) -> HiddenRowsKey {
        let key = self.hidden_rows_key();
        self.hidden_cache.begin_async(key);
        key
    }

    pub fn apply_async_hidden_rows(
        &mut self,
        key: HiddenRowsKey,
        hidden: std::collections::BTreeSet<u32>,
    ) -> bool {
        self.hidden_cache.apply_async(key, hidden)
    }

    // ---- ブック管理 ----

    pub fn new_book(&mut self) -> Result<usize, EditError> {
        self.commit_before_action()?;
        self.untitled_counter += 1;
        let id = self.next_id;
        self.next_id += 1;
        let doc = Document::new(id, FileDocument::new(), self.untitled_counter);
        self.docs.push(doc);
        self.active_doc = self.docs.len() - 1;
        self.hidden_cache.invalidate();
        self.filter_panel = None;
        Ok(self.active_doc)
    }

    pub fn open_book(&mut self, file: FileDocument) -> Result<usize, EditError> {
        self.commit_before_action()?;
        let path = file.path();
        if let Some(existing) = path.and_then(|path| self.doc_index_by_path(path)) {
            self.active_doc = existing;
            self.hidden_cache.invalidate();
            return Ok(existing);
        }
        if self.docs.len() == 1
            && self.docs[0].path.is_none()
            && !self.is_doc_dirty_by_id(self.docs[0].id)
            && self.docs[0].read_book(|b| b.size(0) == (0, 0)).unwrap_or(false)
        {
            let id = self.next_id;
            self.next_id += 1;
            self.docs[0] = Document::new(id, file, 1);
            self.active_doc = 0;
            self.hidden_cache.invalidate();
            return Ok(0);
        }
        let id = self.next_id;
        self.next_id += 1;
        let untitled = if file.path().is_none() {
            self.untitled_counter += 1;
            self.untitled_counter
        } else {
            0
        };
        self.docs.push(Document::new(id, file, untitled));
        self.active_doc = self.docs.len() - 1;
        self.hidden_cache.invalidate();
        Ok(self.active_doc)
    }

    /// 控えから戻したブックを開く。同じファイルを開いていても、戻した内容を捨てない。
    /// 返すのは、開いた場所と、入れ替えで閉じたブック。
    pub fn restore_book(
        &mut self,
        mut file: FileDocument,
    ) -> Result<(usize, Option<u64>), EditError> {
        self.commit_before_action()?;
        if let Some(existing) = file.path().and_then(|path| self.doc_index_by_path(path)) {
            let id = self.docs[existing].id;
            if self.is_doc_dirty_by_id(id) {
                file.detach();
            } else {
                self.replace_book(id, file);
                return Ok((existing, Some(id)));
            }
        }
        self.open_book(file).map(|index| (index, None))
    }

    /// `doc_id` のブックを、読み直したものに入れ替える。
    pub fn replace_book(&mut self, doc_id: u64, file: FileDocument) {
        let Some(index) = self.doc_index_by_id(doc_id) else { return };
        self.editing = None;
        self.suggest = None;
        self.pending_commits.retain(|p| p.doc_id != doc_id);
        let id = self.next_id;
        self.next_id += 1;
        self.docs[index] = Document::new(id, file, 1);
        self.active_doc = index;
        self.hidden_cache.invalidate();
    }

    pub fn switch_book(&mut self, index: usize) -> Result<(), EditError> {
        if index < self.docs.len() && index != self.active_doc {
            self.commit_before_action()?;
            self.active_doc = index;
            self.hidden_cache.invalidate();
            self.filter_panel = None;
        }
        Ok(())
    }

    /// `doc_id` のブックを閉じる。最後の1つを閉じたときは新しい空のブックを開く。
    pub fn close_book_by_id(&mut self, id: u64, discard_edit: bool) -> Result<(), EditError> {
        if !discard_edit {
            self.commit_before_action()?;
        } else if self.editing.as_ref().is_some_and(|e| e.doc_id == id) {
            self.editing = None;
            self.suggest = None;
        }
        let Some(index) = self.doc_index_by_id(id) else {
            return Ok(());
        };
        self.pending_commits.retain(|p| p.doc_id != id);
        self.docs.remove(index);
        if self.docs.is_empty() {
            self.untitled_counter += 1;
            let new_id = self.next_id;
            self.next_id += 1;
            self.docs.push(Document::new(new_id, FileDocument::new(), self.untitled_counter));
            self.active_doc = 0;
        } else if self.active_doc >= self.docs.len() {
            self.active_doc = self.docs.len() - 1;
        } else if index < self.active_doc {
            self.active_doc -= 1;
        }
        self.hidden_cache.invalidate();
        self.filter_panel = None;
        Ok(())
    }

    // ---- シート管理 ----

    pub fn switch_sheet(&mut self, index: usize) -> Result<(), EditError> {
        let count = self.doc().sheets.len();
        if index < count && index != self.doc().active_sheet {
            self.commit_before_action()?;
            self.doc_mut().active_sheet = index;
            self.hidden_cache.invalidate();
            self.filter_panel = None;
        }
        Ok(())
    }

    pub fn add_sheet(&mut self) -> Result<usize, EditError> {
        self.commit_before_action()?;
        let Some(result) = self.doc_mut().write_book(Book::add_sheet) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        let index = result?;
        let doc = self.doc_mut();
        doc.sheets.insert(index, SheetView::default());
        doc.sync_sizes();
        doc.active_sheet = index;
        self.hidden_cache.invalidate();
        self.filter_panel = None;
        Ok(index)
    }

    pub fn rename_sheet(&mut self, index: usize, name: &str) -> Result<(), EditError> {
        self.commit_before_action()?;
        let Some(result) = self.doc_mut().write_book(|b| b.rename_sheet(index, name)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        result?;
        Ok(())
    }

    pub fn delete_sheet(&mut self, index: usize) -> Result<(), EditError> {
        self.commit_before_action()?;
        let Some(result) = self.doc_mut().write_book(|b| b.delete_sheet(index)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        result?;
        let doc = self.doc_mut();
        if index < doc.sheets.len() {
            doc.sheets.remove(index);
        }
        doc.sync_sheet_views();
        self.hidden_cache.invalidate();
        self.filter_panel = None;
        Ok(())
    }

    pub fn move_sheet(&mut self, from: usize, to: usize) -> Result<(), EditError> {
        self.commit_before_action()?;
        let Some(result) = self.doc_mut().write_book(|b| b.move_sheet(from, to)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        result?;
        if from == to {
            return Ok(());
        }
        let doc = self.doc_mut();
        if from < doc.sheets.len() && to < doc.sheets.len() {
            let view = doc.sheets.remove(from);
            doc.sheets.insert(to, view);
            doc.sync_sizes();
            if doc.active_sheet == from {
                doc.active_sheet = to;
            } else if from < doc.active_sheet && doc.active_sheet <= to {
                doc.active_sheet -= 1;
            } else if to <= doc.active_sheet && doc.active_sheet < from {
                doc.active_sheet += 1;
            }
        }
        self.hidden_cache.invalidate();
        Ok(())
    }

    // ---- 選択・移動（Excel と同じキー操作・結合と隠れ行に対応） ----

    pub fn active_cell(&self) -> Pos {
        self.doc().sheet_view().selection.active
    }

    pub fn selection_area(&self) -> Area {
        self.doc().sheet_view().selection.area()
    }

    /// セルをクリック・ドラッグして選ぶ（結合セルなら結合全体を選ぶ）。
    pub fn select_cell(&mut self, pos: Pos, extend: bool) {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let anchor = doc.sheet_view().selection.anchor;
        let next = doc
            .read_book(|b| {
                let merges = b.merges(sheet);
                if extend {
                    selection_extended_for_merges(anchor, pos, merges)
                } else {
                    selection_for_cell(pos, merges)
                }
            })
            .unwrap_or_else(|| {
                let mut s = doc.sheet_view().selection;
                if extend {
                    s.extend_to(pos);
                } else {
                    s.move_to(pos);
                }
                s
            });
        self.doc_mut().sheet_view_mut().selection = next;
        self.suggest = None;
        self.select_chart(None);
    }

    pub fn pending_display(&self, doc_id: u64, sheet: usize, pos: Pos) -> Option<&str> {
        self.pending_commits
            .iter()
            .rev()
            .find(|p| p.doc_id == doc_id && p.sheet == sheet && p.cell == pos)
            .map(|p| p.text.as_str())
    }

    pub fn active_cell_edit_text(&self) -> String {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let pos = doc.sheet_view().selection.active;
        let canonical =
            doc.read_book(|b| b.merges(sheet).find(pos).map_or(pos, |m| m.first)).unwrap_or(pos);
        if let Some(pending) = self.pending_display(doc.id, sheet, canonical) {
            return pending.to_owned();
        }
        doc.read_book(|b| cell_edit_text(b, sheet, canonical)).unwrap_or_default()
    }

    pub fn move_arrow(&mut self, dir: MoveDir, shift: bool, ctrl: bool) {
        let sel = self.doc().sheet_view().selection;
        let base = if shift { sel.focus } else { sel.active };
        let target = self.arrow_target(base, dir, ctrl);
        self.select_cell(target, shift);
    }

    /// `base` から矢印で移る先。隠した行と列は飛ばす。
    pub(super) fn arrow_target(&mut self, base: Pos, dir: MoveDir, ctrl: bool) -> Pos {
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let target = if ctrl {
            doc.read_book(|b| ctrl_jump_visible(b, sheet, base, dir, &hidden)).unwrap_or(base)
        } else {
            doc.read_book(|b| step_arrow_target(base, dir, b.merges(sheet), &hidden))
                .unwrap_or_else(|| match dir {
                    MoveDir::Up => Pos::new(next_visible_row(base.row, -1, &hidden), base.column),
                    MoveDir::Down => Pos::new(next_visible_row(base.row, 1, &hidden), base.column),
                    MoveDir::Left => Pos::new(base.row, base.column.saturating_sub(1).max(1)),
                    MoveDir::Right => {
                        Pos::new(base.row, base.column.saturating_add(1).min(MAX_COLUMNS))
                    }
                })
        };
        self.skip_hidden_columns(target, base, dir)
    }

    /// 横に動くときに、隠した列を飛ばす。先がすべて隠れていれば、動かない。
    fn skip_hidden_columns(&self, target: Pos, base: Pos, dir: MoveDir) -> Pos {
        let hidden = self.doc().sheet_view().sizes.lines.hidden_columns();
        let mut column = target.column;
        while hidden.contains(&column) {
            column = match dir {
                MoveDir::Left if column > 1 => column - 1,
                MoveDir::Right if column < MAX_COLUMNS => column + 1,
                _ => return base,
            };
        }
        Pos::new(target.row, column)
    }

    /// 隠れた行と結合セルを考慮した Enter / Shift+Enter 移動。
    pub fn step_enter(&mut self, backward: bool) {
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let area = self.selection_area();
        let is_single_unit = self
            .doc()
            .read_book(|b| {
                let sheet = self.doc().active_sheet;
                area.first == area.last
                    || b.merges(sheet).find(area.first).is_some_and(|m| m == area)
            })
            .unwrap_or(area.first == area.last);

        if is_single_unit {
            let dir = if backward { MoveDir::Up } else { MoveDir::Down };
            self.move_arrow(dir, false, false);
            return;
        }
        let columns = self.doc().sheet_view().sizes.lines.hidden_columns().clone();
        let sel = &mut self.doc_mut().sheet_view_mut().selection;
        let max_tries = (area.last.row - area.first.row + 1)
            .saturating_mul(area.last.column - area.first.column + 1)
            .min(1024);
        for _ in 0..max_tries {
            sel.step_enter(backward);
            if !hidden.contains(&sel.active.row) && !columns.contains(&sel.active.column) {
                break;
            }
        }
    }

    /// 隠れた行と結合セルを考慮した Tab / Shift+Tab 移動。
    pub fn step_tab(&mut self, backward: bool) {
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let area = self.selection_area();
        let is_single_unit = self
            .doc()
            .read_book(|b| {
                let sheet = self.doc().active_sheet;
                area.first == area.last
                    || b.merges(sheet).find(area.first).is_some_and(|m| m == area)
            })
            .unwrap_or(area.first == area.last);

        if is_single_unit {
            let dir = if backward { MoveDir::Left } else { MoveDir::Right };
            self.move_arrow(dir, false, false);
            return;
        }
        let columns = self.doc().sheet_view().sizes.lines.hidden_columns().clone();
        let sel = &mut self.doc_mut().sheet_view_mut().selection;
        let max_tries = (area.last.row - area.first.row + 1)
            .saturating_mul(area.last.column - area.first.column + 1)
            .min(1024);
        for _ in 0..max_tries {
            sel.step_tab(backward);
            if !hidden.contains(&sel.active.row) && !columns.contains(&sel.active.column) {
                break;
            }
        }
    }

    pub fn move_home(&mut self, shift: bool, ctrl: bool) {
        self.ensure_hidden_rows_sync();
        let sel = self.doc().sheet_view().selection;
        let base = if shift { sel.focus } else { sel.active };
        let target = if ctrl {
            let first_row = self.hidden_cache.index.next_visible_at_or_after(1).unwrap_or(1);
            Pos::new(first_row, 1)
        } else {
            Pos::new(base.row, 1)
        };
        self.select_cell(target, shift);
    }

    pub fn move_ctrl_end(&mut self, shift: bool) {
        self.ensure_hidden_rows_sync();
        let doc = self.doc();
        let (rows, cols) = doc.read_book(|b| b.size(doc.active_sheet)).unwrap_or((1, 1));
        let row =
            self.hidden_cache.index.prev_visible_at_or_before(rows.max(1)).unwrap_or(rows.max(1));
        let target = Pos::new(row, cols.max(1));
        self.select_cell(target, shift);
    }

    pub fn move_page(&mut self, down: bool, page_rows: u32, shift: bool) {
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let step = page_rows.max(1).min(i32::MAX as u32) as i32;
        let sel = self.doc().sheet_view().selection;
        let base = if shift { sel.focus } else { sel.active };
        let row = next_visible_row(base.row, if down { step } else { -step }, &hidden);
        let target = Pos::new(row, base.column);
        self.select_cell(target, shift);
    }

    pub fn select_all(&mut self, first_visible: Pos) {
        self.doc_mut().sheet_view_mut().selection.select_all(first_visible);
    }

    // ---- 編集と日本語入力（P11）・保存中の入力保持 ----

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    pub fn is_composing(&self) -> bool {
        self.editing.as_ref().is_some_and(|e| e.composing)
    }

    fn edit_target_cell(&self) -> Pos {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let pos = doc.sheet_view().selection.active;
        doc.read_book(|b| b.merges(sheet).find(pos).map_or(pos, |m| m.first)).unwrap_or(pos)
    }

    /// F2・ダブルクリック・数式バーで既存の値を編集し始める。結合セルは左上を編集する。
    /// 裏でブックを使っていて中身を読めないときは、空の内容で上書きしないように `None` を返す。
    pub fn start_edit(&mut self, origin: EditOrigin) -> Option<String> {
        self.wait_for_background();
        if self.doc().read_book(|_| ()).is_none() {
            self.set_info("裏の処理が終わるまで、お待ちください");
            return None;
        }
        let text = self.active_cell_edit_text();
        let cell = self.edit_target_cell();
        let doc = self.doc();
        self.editing = Some(EditState {
            doc_id: doc.id,
            sheet: doc.active_sheet,
            cell,
            origin,
            text: text.clone(),
            composing: false,
            error: None,
            warned: None,
            pointing: None,
            peeking: false,
        });
        self.suggest = None;
        self.selected_chart = None;
        self.selected_figure = None;
        Some(text)
    }

    /// 選択中のセルで打ち始めた（日本語の変換開始も含む）。最初の文字を落とさない。
    pub fn on_input_changed(&mut self, text: String, composing: bool, from_formula_bar: bool) {
        if let Some(edit) = &mut self.editing {
            edit.text = text;
            edit.composing = composing;
            edit.error = None;
            edit.pointing = None;
            return;
        }
        self.select_chart(None);
        self.suggest = None;
        let cell = self.edit_target_cell();
        let doc = self.doc();
        self.editing = Some(EditState {
            doc_id: doc.id,
            sheet: doc.active_sheet,
            cell,
            origin: if from_formula_bar { EditOrigin::FormulaBar } else { EditOrigin::Overwrite },
            text,
            composing,
            error: None,
            warned: None,
            pointing: None,
            peeking: false,
        });
    }

    /// 編集中にキーが押されたときの処理。変換中（P11）は確定・移動しない。
    pub fn handle_edit_key(&mut self, key: EditKey) -> EditKeyOutcome {
        let Some(edit) = &self.editing else {
            return EditKeyOutcome::PassToInput;
        };
        if edit.composing {
            return EditKeyOutcome::IgnoredByIme;
        }
        match key {
            EditKey::Escape => {
                self.cancel_edit();
                EditKeyOutcome::Cancelled
            }
            EditKey::Enter { shift } => match self.commit_edit() {
                Ok(()) => {
                    self.step_enter(shift);
                    EditKeyOutcome::Committed
                }
                Err(_) => EditKeyOutcome::InvalidFormula,
            },
            EditKey::Tab { shift } => match self.commit_edit() {
                Ok(()) => {
                    self.step_tab(shift);
                    EditKeyOutcome::Committed
                }
                Err(_) => EditKeyOutcome::InvalidFormula,
            },
            // 左右は文字の中を、複数行の上下は行の間を動く。どちらも入力欄に任せる。
            EditKey::Arrow(MoveDir::Left | MoveDir::Right) => EditKeyOutcome::PassToInput,
            // 数式バーは1行で見せるので、上下は確定になる。
            EditKey::Arrow(_)
                if edit.origin != EditOrigin::FormulaBar && edit.text.contains('\n') =>
            {
                EditKeyOutcome::PassToInput
            }
            EditKey::Arrow(dir) => match self.commit_edit() {
                Ok(()) => {
                    self.move_arrow(dir, false, false);
                    EditKeyOutcome::Committed
                }
                Err(_) => EditKeyOutcome::InvalidFormula,
            },
        }
    }

    /// 編集中の内容をセルへ書き込む。
    /// 保存や裏の計算でロックが取れないときは、入力を捨てず保留キューへ積み、使えるようになったら反映する。
    pub fn commit_edit(&mut self) -> Result<(), String> {
        let Some(edit) = self.editing.clone() else {
            return Ok(());
        };
        let Some(doc_index) = self.doc_index_by_id(edit.doc_id) else {
            self.editing = None;
            return Ok(());
        };
        self.suggest = None;
        self.wait_for_background();
        // 古い保留を先に反映する。残っているなら、順番が入れ替わらないように後ろへ並べる。
        if !self.pending_commits.is_empty() {
            let _ = self.flush_pending_commits();
        }
        let result = if self.pending_commits.iter().any(|p| p.doc_id == edit.doc_id) {
            None
        } else {
            let accepted = edit.warned.as_ref() == Some(&edit.text);
            self.docs[doc_index]
                .write_book(|b| enter_text(b, edit.sheet, edit.cell, &edit.text, accepted))
        };
        match result {
            None => {
                // 裏でブックを使っているため、打った文字を捨てずに保留し、後で反映する。
                self.return_from_peek(&edit);
                self.pending_commits.push(PendingCommit {
                    doc_id: edit.doc_id,
                    sheet: edit.sheet,
                    cell: edit.cell,
                    text: edit.text,
                });
                self.editing = None;
                self.set_info("裏の処理が終わりしだい反映します");
                Ok(())
            }
            Some(Ok(info)) => {
                self.editing = None;
                self.return_from_peek(&edit);
                self.clear_notice();
                if let Some(info) = info {
                    self.set_info(info);
                }
                Ok(())
            }
            Some(Err(refusal)) => {
                let msg = refusal.message;
                if let Some(cur) = &mut self.editing {
                    cur.error = Some(msg.clone());
                    cur.warned = refusal.can_continue.then_some(edit.text);
                }
                self.set_error(msg.clone());
                Err(msg)
            }
        }
    }

    /// 保留していた入力を、打った順に Book へ反映する。まだ使えないブックの分は残す。
    pub fn flush_pending_commits(&mut self) -> Result<usize, String> {
        let pending = std::mem::take(&mut self.pending_commits);
        let mut applied = 0usize;
        let mut first_err: Option<String> = None;
        for item in pending {
            let Some(doc_index) = self.doc_index_by_id(item.doc_id) else {
                continue;
            };
            if self.pending_commits.iter().any(|p| p.doc_id == item.doc_id) {
                self.pending_commits.push(item);
                continue;
            }
            let res = self.docs[doc_index]
                .write_book(|b| enter_text(b, item.sheet, item.cell, &item.text, false));
            match res {
                None => self.pending_commits.push(item),
                Some(Ok(_)) => {
                    applied += 1;
                }
                Some(Err(err)) => {
                    let mut msg = err.message;
                    if self.editing.is_none() {
                        self.editing = Some(EditState {
                            doc_id: item.doc_id,
                            sheet: item.sheet,
                            cell: item.cell,
                            origin: EditOrigin::InCell,
                            text: item.text,
                            composing: false,
                            error: Some(msg.clone()),
                            warned: None,
                            pointing: None,
                            peeking: false,
                        });
                    } else {
                        // ほかのセルを編集中なので割り込まず、打った内容を知らせに残す。
                        msg = format!("{} の「{}」を反映できません：{msg}", item.cell, item.text);
                    }
                    let all = match first_err.take() {
                        Some(before) => format!("{before}\n{msg}"),
                        None => msg,
                    };
                    self.set_error(all.clone());
                    first_err = Some(all);
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(applied),
        }
    }

    pub fn cancel_edit(&mut self) {
        self.suggest = None;
        // 断った理由は、入力をやめたら要らない。
        let Some(edit) = self.editing.take() else { return };
        self.return_from_peek(&edit);
        if edit.error.is_some() {
            self.clear_notice();
        }
    }

    // ---- 消去・コピー・貼り付け・フィル・行と列の操作（フィルター中の可視行のみ対象） ----

    pub fn clear_selection(&mut self) -> Result<(), EditError> {
        self.commit_before_action()?;
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let clears = self
            .doc()
            .read_book(|b| collect_clear_cells_visible(b, sheet, area, &hidden))
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))?;
        if clears.is_empty() {
            return Ok(());
        }
        let Some(res) = self.doc_mut().write_book(|b| b.set_cells(sheet, "消去", clears)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res
    }

    pub fn copy(&mut self, is_cut: bool) -> Option<String> {
        if self.commit_before_action().is_err() {
            return None;
        }
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let doc = self.doc();
        let doc_id = doc.id;
        let sheet = doc.active_sheet;
        let area = doc.sheet_view().selection.area();
        let clip = doc.read_book(|b| copy_area_visible(b, doc_id, sheet, area, is_cut, &hidden))?;
        let tsv = clip.tsv.clone();
        self.clipboard = Some(clip);
        Some(tsv)
    }

    /// クリップボードの文字を貼り付ける（フィルター中は見えている行だけを対象にする）。
    pub fn paste_text(&mut self, clipboard_text: &str) -> Result<Area, EditError> {
        self.commit_before_action()?;
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let doc_id = self.doc().id;
        let sheet = self.doc().active_sheet;
        let target = self.selection_area();
        let mut internal = self.clipboard.clone();
        let mut notice = None;
        let busy = || EditError::Engine("保存中のため変更できません".to_owned());
        if let Some(cut) = internal.as_mut().filter(|c| c.is_cut && c.tsv == clipboard_text) {
            let last_row = target.first.row.saturating_add(cut.rows.saturating_sub(1));
            let filtered = !cut.source_rows.is_empty()
                || hidden.range(target.first.row..=last_row).next().is_some();
            if cut.source_doc_id != doc_id {
                notice = Some("別のブックへは移動できないため、コピーとして貼り付けました");
            } else {
                // 行の挿入などで元のセルが変わっていたら、別の内容を動かしたり消したりしないようにコピーにする。
                let (from, area) = (cut.source_sheet, cut.source_area);
                let same = self
                    .doc()
                    .read_book(|b| {
                        if cut.source_rows.is_empty() {
                            return copy_area(b, doc_id, from, area, true).cells == cut.cells;
                        }
                        cut.cells.iter().all(|(row, column, cell)| {
                            let at = Pos::new(cut.original_row(*row), area.first.column + column);
                            b.cell(from, at) == *cell
                        })
                    })
                    .ok_or_else(busy)?;
                if !same {
                    notice =
                        Some("切り取った後に元のセルが変わったため、コピーとして貼り付けました");
                    cut.is_cut = false;
                } else if !filtered {
                    return self.move_cells(from, area, sheet, target.first);
                } else if from != sheet {
                    notice = Some("隠れた行があるため、移動せずにコピーとして貼り付けました");
                }
            }
        }
        let (mut writes, pasted_area) = self
            .doc()
            .read_book(|b| {
                plan_paste_visible(
                    b,
                    doc_id,
                    sheet,
                    target,
                    clipboard_text,
                    internal.as_ref(),
                    &hidden,
                )
            })
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))??;

        let cut_match = internal.as_ref().filter(|c| c.is_cut && c.tsv == clipboard_text);
        let same_sheet_cut =
            cut_match.filter(|c| c.source_doc_id == doc_id && c.source_sheet == sheet);

        if let Some(cut) = same_sheet_cut {
            let written_positions: std::collections::BTreeSet<Pos> =
                writes.iter().map(|(p, _)| *p).collect();
            let mut combined = Vec::with_capacity(cut.cells.len() + writes.len());
            for (dr, dc, cell) in &cut.cells {
                let row = cut.original_row(*dr);
                if hidden.contains(&row) {
                    continue;
                }
                let pos = Pos::new(row, cut.source_area.first.column + dc);
                if !written_positions.contains(&pos) {
                    combined
                        .push((pos, Cell { content: Content::Empty, format: cell.format.clone() }));
                }
            }
            combined.append(&mut writes);
            writes = combined;
        }
        if writes.is_empty() {
            return Ok(pasted_area);
        }
        self.apply_cells_batch(sheet, "貼り付け", writes, pasted_area)?;
        if same_sheet_cut.is_some() {
            self.clipboard = None;
        }
        if let Some(notice) = notice {
            self.set_info(notice);
        }
        Ok(pasted_area)
    }

    /// 切り取ったセルを移す。書式も移り、ほかの数式の参照も追いかける。
    fn move_cells(
        &mut self,
        from: usize,
        area: Area,
        sheet: usize,
        target: Pos,
    ) -> Result<Area, EditError> {
        let moved = self
            .doc_mut()
            .write_book(|b| b.move_cells(from, area, sheet, target))
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))?
            .map_err(|error| match error {
                MoveError::Edit(error) => error,
                other => EditError::Engine(other.to_string()),
            })?;
        self.clipboard = None;
        self.doc_mut().sheet_view_mut().selection = Selection::from_area(moved);
        Ok(moved)
    }

    /// 裏または分割で準備した貼り付け結果を1回の操作として適用する。
    pub fn apply_cells_batch(
        &mut self,
        sheet: usize,
        label: &'static str,
        writes: Vec<(Pos, Cell)>,
        select_area: Area,
    ) -> Result<(), EditError> {
        if writes.is_empty() {
            return Ok(());
        }
        let Some(res) = self.doc_mut().write_book(|b| b.enter_cells(sheet, label, writes)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res?;
        let doc = self.doc_mut();
        if doc.active_sheet == sheet {
            doc.sheet_view_mut().selection = Selection::from_area(select_area);
        }
        Ok(())
    }

    pub fn fill_down(&mut self) -> Result<(), EditError> {
        self.commit_before_action()?;
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let writes = self
            .doc()
            .read_book(|b| plan_fill_down_visible(b, sheet, area, &hidden))
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))?;
        self.apply_cells_batch(sheet, "下へフィル", writes, area)
    }

    pub fn fill_right(&mut self) -> Result<(), EditError> {
        self.commit_before_action()?;
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let writes = self
            .doc()
            .read_book(|b| plan_fill_right_visible(b, sheet, area, &hidden))
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))?;
        self.apply_cells_batch(sheet, "右へフィル", writes, area)
    }

    pub fn autofill(&mut self, source: Area, target: Area) -> Result<(), EditError> {
        self.commit_before_action()?;
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let sheet = self.doc().active_sheet;
        let writes = self
            .doc()
            .read_book(|b| plan_autofill_visible(b, sheet, source, target, &hidden))
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))?;
        self.apply_cells_batch(sheet, "フィル", writes, target)
    }

    pub fn insert_lines(&mut self, axis: Axis) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let (at, count) = match axis {
            Axis::Rows => (area.first.row, area.last.row - area.first.row + 1),
            Axis::Columns => (area.first.column, area.last.column - area.first.column + 1),
        };
        let Some(res) = self.doc_mut().write_book(|b| b.insert(sheet, axis, at, count)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res
    }

    pub fn delete_lines(&mut self, axis: Axis) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let (at, count) = match axis {
            Axis::Rows => (area.first.row, area.last.row - area.first.row + 1),
            Axis::Columns => (area.first.column, area.last.column - area.first.column + 1),
        };
        let Some(res) = self.doc_mut().write_book(|b| b.delete(sheet, axis, at, count)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res
    }

    /// 動かしている間の列幅・行高を、1回の操作としてブックに入れる。
    pub fn commit_sizes(&mut self, axis: Axis) -> Result<(), EditError> {
        let sheet = self.doc().active_sheet;
        let sizes = self.doc().sheet_view().sizes.lines.clone();
        self.change_sizes(sheet, axis, sizes)
    }

    fn change_sizes(&mut self, sheet: usize, axis: Axis, sizes: Sizes) -> Result<(), EditError> {
        let label = match axis {
            Axis::Rows => "行の高さの変更",
            Axis::Columns => "列の幅の変更",
        };
        let Some(res) = self.doc_mut().write_book(|b| b.set_sizes(sheet, label, sizes)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        self.hidden_cache.invalidate();
        res
    }

    /// 選んでいる行か列を隠すか、再び見せる。
    pub fn set_lines_hidden(&mut self, axis: Axis, hidden: bool) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let (first, last) = match axis {
            Axis::Rows => (area.first.row, area.last.row),
            Axis::Columns => (area.first.column, area.last.column),
        };
        if hidden && (first, last) == (1, axis.limit()) {
            return Err(EditError::Engine("すべてを隠すことはできません".to_owned()));
        }
        let mut sizes = self.doc().sheet_view().sizes.lines.clone();
        sizes.set_hidden(axis, first, last, hidden);
        self.change_sizes(sheet, axis, sizes)
    }

    pub fn undo(&mut self) -> Result<Option<&'static str>, EditError> {
        self.commit_before_action()?;
        let Some(res) = self.doc_mut().write_book(Book::undo) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        let label = res?;
        if label.is_some() {
            self.doc_mut().sync_sheet_views();
            self.hidden_cache.invalidate();
        }
        Ok(label)
    }

    pub fn redo(&mut self) -> Result<Option<&'static str>, EditError> {
        self.commit_before_action()?;
        let Some(res) = self.doc_mut().write_book(Book::redo) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        let label = res?;
        if label.is_some() {
            self.doc_mut().sync_sheet_views();
            self.hidden_cache.invalidate();
        }
        Ok(label)
    }

    // ---- 集計キャッシュ（版・選択が変わったときだけ計算し、計算中は前の値を消す） ----

    pub fn summary_key(&self) -> SummaryKey {
        let doc = self.doc();
        SummaryKey {
            doc_id: doc.id,
            sheet: doc.active_sheet,
            area: doc.sheet_view().selection.area(),
            revision: doc.current_revision(),
        }
    }

    pub fn summary_needs_update(&self) -> bool {
        self.summary_key != Some(self.summary_key())
    }

    /// 同期で全件集計してキャッシュへ入れる（小さい範囲・テスト用）。
    pub fn refresh_summary_sync(&mut self) -> SelectionSummary {
        self.ensure_hidden_rows_sync();
        let hidden = self.hidden_cache.index.arc();
        let key = self.summary_key();
        let summary = self
            .doc()
            .read_book(|b| selection_summary_visible(b, key.sheet, key.area, &hidden))
            .unwrap_or_default();
        self.summary_key = Some(key);
        self.summary_state = if summary.count > 0 {
            SummaryState::Ready(summary.clone())
        } else {
            SummaryState::Empty
        };
        summary
    }

    /// 大きい範囲の集計を裏で始める前に呼ぶ。計算中は前の値を残さない。
    pub fn begin_async_summary(&mut self) -> SummaryKey {
        let key = self.summary_key();
        self.summary_key = Some(key);
        self.summary_state = SummaryState::Computing;
        key
    }

    /// 裏の集計結果を反映する。選択や内容がすでに変わっていれば捨てる。
    pub fn apply_async_summary(&mut self, key: SummaryKey, summary: SelectionSummary) -> bool {
        if self.summary_key != Some(key) {
            return false;
        }
        self.summary_state =
            if summary.count > 0 { SummaryState::Ready(summary) } else { SummaryState::Empty };
        true
    }

    pub fn active_error(&self) -> Option<Explanation> {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let pos = doc.sheet_view().selection.active;
        doc.read_book(|b| explain(b, sheet, pos)).flatten()
    }

    pub fn jump_to(&mut self, sheet: usize, pos: Pos) -> Result<(), EditError> {
        self.commit_before_action()?;
        let count = self.doc().sheets.len();
        if sheet < count {
            let switched = self.doc().active_sheet != sheet;
            self.doc_mut().active_sheet = sheet;
            if switched {
                self.hidden_cache.invalidate();
            }
            self.select_cell(pos, false);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use rust_crisp_sheet_core::Value;
    use rust_crisp_sheet_core::address::MAX_ROWS;

    #[test]
    fn restored_work_survives_an_open_copy_of_the_file() {
        let folder =
            std::env::temp_dir().join(format!("rust_crisp_sheet_state_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("a.csv");
        std::fs::write(&path, "1\n").unwrap();
        let read = |text: Option<&str>| {
            let watch = rust_crisp_sheet_io::Watch::default();
            let mut file = FileDocument::open(&path, Default::default(), &watch).unwrap();
            if let Some(text) = text {
                file.book.type_text(0, Pos::new(1, 1), text).unwrap();
            }
            file
        };
        let mut ws = WorkspaceState::new();
        ws.open_book(read(None)).unwrap();
        let clean = ws.doc().id;
        let value = |ws: &WorkspaceState, index: usize| {
            ws.docs[index].read_book(|b| b.value(0, Pos::new(1, 1))).unwrap()
        };

        // 変更のないブックは、戻した内容と入れ替える。
        let (index, closed) = ws.restore_book(read(Some("2"))).unwrap();
        assert_eq!((ws.docs.len(), closed), (1, Some(clean)));
        assert_eq!(value(&ws, index), Value::Number(2.));
        assert!(ws.docs[index].is_dirty());

        // 変更のあるブックは残し、別のブックにする。
        let (other, closed) = ws.restore_book(read(Some("3"))).unwrap();
        assert_eq!((ws.docs.len(), closed), (2, None));
        assert_eq!((value(&ws, index), value(&ws, other)), (Value::Number(2.), Value::Number(3.)));
        assert!(ws.docs[other].path.is_none() && ws.docs[other].is_dirty());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn close_plan_saves_all_dirty_books_in_order_by_id() {
        let mut ws = WorkspaceState::new();
        let id1 = ws.doc().id;
        ws.on_input_changed("10".into(), false, false);
        ws.commit_edit().unwrap();

        ws.new_book().unwrap();
        let id2 = ws.doc().id;
        ws.on_input_changed("20".into(), false, false);
        ws.commit_edit().unwrap();

        ws.new_book().unwrap();
        let id3 = ws.doc().id;
        // 3冊目は未変更。
        assert!(!ws.is_doc_dirty_by_id(id3));

        let mut plan = ClosePlan::for_target(&ws, CloseTarget::Window);
        assert_eq!(plan.next_action(&ws), CloseAction::SaveBook(id1));

        // 1冊目を保存しても、2冊目が残っているので閉じない。
        let idx1 = ws.doc_index_by_id(id1).unwrap();
        ws.docs[idx1].mark_saved(Some(PathBuf::from("a.xlsx")), 1);
        plan.on_saved(id1);
        assert_eq!(plan.next_action(&ws), CloseAction::SaveBook(id2));

        // 1冊目を途中で閉じても、doc_id で2冊目を正しく追える。
        ws.close_book_by_id(id1, false).unwrap();
        assert_eq!(plan.next_action(&ws), CloseAction::SaveBook(id2));

        let idx2 = ws.doc_index_by_id(id2).unwrap();
        ws.docs[idx2].mark_saved(Some(PathBuf::from("b.xlsx")), 1);
        plan.on_saved(id2);
        assert_eq!(plan.next_action(&ws), CloseAction::Finish(CloseTarget::Window));
    }

    #[test]
    fn switching_sheets_or_books_commits_edit_and_aborts_on_invalid_formula() {
        let mut ws = WorkspaceState::new();
        ws.on_input_changed("42".into(), false, false);
        assert!(ws.is_editing());

        // 編集中にシートを追加しても入力が消えず確定される。
        let s2 = ws.add_sheet().unwrap();
        assert_eq!(s2, 1);
        assert!(!ws.is_editing());
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(), Value::Number(42.));

        // 誤った数式のままシート切替・ブック新規をすると理由を出して中止される。
        ws.on_input_changed("=SUM(A1".into(), false, false);
        assert!(ws.switch_sheet(0).is_err());
        assert_eq!(ws.doc().active_sheet, 1);
        assert!(ws.is_editing());
        assert!(ws.editing.as_ref().unwrap().error.is_some());

        assert!(ws.new_book().is_err());
        assert_eq!(ws.docs.len(), 1);
        assert!(ws.is_editing());
    }

    #[test]
    fn dirty_flag_ignores_noop_edits_and_stays_safe_past_history_limit() {
        let mut ws = WorkspaceState::new();
        ws.on_input_changed("100".into(), false, false);
        ws.commit_edit().unwrap();
        ws.doc_mut().mark_saved(Some(PathBuf::from("a.xlsx")), 1);
        assert!(!ws.doc().is_dirty());

        // 同じ値を確定しても版が増えないため、直後の元に戻すで変更ありに戻る。
        ws.on_input_changed("100".into(), false, false);
        ws.commit_edit().unwrap();
        assert!(!ws.doc().is_dirty());

        ws.undo().unwrap();
        assert!(ws.doc().is_dirty());

        // 履歴上限（1,000件）を超える編集の後は、最後まで元に戻しても安全側で変更あり。
        ws.doc_mut().mark_saved(Some(PathBuf::from("a.xlsx")), 1);
        for i in 1..=1_005 {
            ws.on_input_changed(i.to_string(), false, false);
            ws.commit_edit().unwrap();
        }
        while ws.undo().unwrap().is_some() {}
        assert!(ws.doc().is_dirty());
    }

    #[test]
    fn saving_keeps_visible_cache_and_defers_typed_commits_until_unlock() {
        let mut ws = WorkspaceState::new();
        ws.on_input_changed("10".into(), false, false);
        ws.commit_edit().unwrap();

        // 直前の見えていた内容をキャッシュに取る。
        let mut cache = VisibleCache::default();
        let doc_id = ws.doc().id;
        ws.doc().read_book(|b| cache.update_from_book(doc_id, 0, b, 1..=10, 1..=5)).unwrap();

        // 裏で保存中を再現（Mutex を占有）。
        let saved_rev = ws.doc().current_revision();
        let shared = ws.doc().shared_file();
        let guard = shared.lock().unwrap();
        assert!(ws.doc().read_book(|_| ()).is_none());
        // キャッシュには直前の内容が残っている。
        assert_eq!(cache.cells.get(&Pos::new(1, 1)).map(|c| c.text.as_str()), Some("10"));

        // 保存中に打って確定しても文字を捨てず保留する。
        ws.jump_to(0, Pos::new(2, 1)).unwrap();
        ws.on_input_changed("保存中の入力".into(), false, false);
        assert_eq!(ws.handle_edit_key(EditKey::Enter { shift: false }), EditKeyOutcome::Committed);
        assert_eq!(ws.pending_display(doc_id, 0, Pos::new(2, 1)), Some("保存中の入力"));
        assert!(ws.is_doc_dirty_by_id(doc_id));

        // 保存終了（ロック解放）-> 保存開始時の版で mark_saved_revision -> 保留分を反映すると変更ありに戻る。
        drop(guard);
        ws.doc_mut().mark_saved_revision(saved_rev, Some(PathBuf::from("a.xlsx")), 1);
        let applied = ws.flush_pending_commits().unwrap();
        assert_eq!(applied, 1);
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(2, 1))).unwrap(),
            Value::Text("保存中の入力".into())
        );
        assert!(ws.doc().is_dirty());
    }

    #[test]
    fn deferred_input_during_background_work_keeps_typed_order() {
        let mut ws = WorkspaceState::new();
        let shared = ws.doc().shared_file();
        let at = Pos::new(1, 1);
        let enter = |ws: &mut WorkspaceState, text: &str| {
            ws.select_cell(at, false);
            ws.on_input_changed(text.into(), false, false);
            ws.commit_edit().unwrap();
        };

        // 保存ではない裏の計算がブックを使っている間に、同じセルへ2回打つ。
        let guard = shared.lock().unwrap();
        enter(&mut ws, "古い");
        enter(&mut ws, "途中");
        assert_eq!(ws.pending_commits.len(), 2);
        drop(guard);

        // 使えるようになった後の入力では、古い保留が先に反映され、最後の入力が残る。
        enter(&mut ws, "新しい");
        assert!(ws.pending_commits.is_empty());
        let value = |ws: &WorkspaceState| ws.doc().read_book(|b| b.value(0, at)).unwrap();
        assert_eq!(value(&ws), Value::Text("新しい".into()));
        ws.undo().unwrap();
        assert_eq!(value(&ws), Value::Text("途中".into()));

        // 保存しなくても、次の操作の前に反映される。
        let guard = shared.lock().unwrap();
        enter(&mut ws, "保留");
        drop(guard);
        ws.commit_before_action().unwrap();
        assert_eq!(value(&ws), Value::Text("保留".into()));

        // ほかのセルを編集中に、保留した数式の誤りがわかっても、編集中の文字は消えない。
        let guard = shared.lock().unwrap();
        enter(&mut ws, "=1+");
        drop(guard);
        ws.select_cell(Pos::new(5, 5), false);
        ws.on_input_changed("編集中".into(), false, false);
        assert!(ws.flush_pending_commits().is_err());
        assert_eq!(ws.editing.as_ref().unwrap().text, "編集中");
        assert!(ws.notice.as_ref().unwrap().message.contains("=1+"));
    }

    #[test]
    fn header_and_select_all_keep_active_at_visible_start() {
        let mut sel = Selection::default();
        sel.select_col(2, false, 15);
        assert_eq!(sel.area(), Area { first: Pos::new(1, 2), last: Pos::new(MAX_ROWS, 2) });
        assert_eq!(sel.active, Pos::new(15, 2));

        sel.select_row(4, false, 3);
        assert_eq!(sel.area(), Area { first: Pos::new(4, 1), last: Pos::new(4, MAX_COLUMNS) });
        assert_eq!(sel.active, Pos::new(4, 3));

        sel.select_all(Pos::new(10, 2));
        assert_eq!(
            sel.area(),
            Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, MAX_COLUMNS) }
        );
        assert_eq!(sel.active, Pos::new(10, 2));
    }

    #[test]
    fn enter_and_tab_keep_selection_area_intact() {
        let mut sel = Selection::cell(Pos::new(1, 1));
        sel.extend_to(Pos::new(2, 2));
        let expected = Area { first: Pos::new(1, 1), last: Pos::new(2, 2) };
        assert_eq!(sel.area(), expected);

        sel.step_enter(false);
        assert_eq!(sel.active, Pos::new(2, 1));
        assert_eq!(sel.area(), expected);

        sel.step_enter(false);
        assert_eq!(sel.active, Pos::new(1, 2));
        assert_eq!(sel.area(), expected);

        sel.step_tab(false);
        assert_eq!(sel.active, Pos::new(2, 1));
        assert_eq!(sel.area(), expected);

        sel.step_tab(true);
        assert_eq!(sel.active, Pos::new(1, 2));
        assert_eq!(sel.area(), expected);
    }

    #[test]
    fn async_summary_clears_previous_value_and_ignores_stale_results() {
        let mut ws = WorkspaceState::new();
        ws.on_input_changed("10".into(), false, false);
        ws.commit_edit().unwrap();
        let s1 = ws.refresh_summary_sync();
        assert_eq!(s1.sum, Some(10.));
        assert!(!ws.summary_needs_update());

        // 選択が変わると計算中になり、前の値（10）を残さない。
        ws.move_arrow(MoveDir::Right, false, false);
        assert!(ws.summary_needs_update());
        let old_key = ws.begin_async_summary();
        assert_eq!(ws.summary_state, SummaryState::Computing);

        // さらに選択が変わったら、古い鍵の計算結果は捨てられる。
        ws.move_arrow(MoveDir::Right, false, false);
        let new_key = ws.begin_async_summary();
        assert!(!ws.apply_async_summary(old_key, s1));
        assert_eq!(ws.summary_state, SummaryState::Computing);
        assert!(ws.apply_async_summary(
            new_key,
            SelectionSummary { count: 2, numeric_count: 2, sum: Some(50.), average: Some(25.) }
        ));
        assert!(matches!(ws.summary_state, SummaryState::Ready(ref s) if s.sum == Some(50.)));
    }

    #[test]
    fn ime_composition_blocks_enter_escape_and_arrow() {
        let mut ws = WorkspaceState::new();
        ws.on_input_changed("に".into(), true, false);
        assert!(ws.is_editing());
        assert!(ws.is_composing());
        assert_eq!(
            ws.handle_edit_key(EditKey::Enter { shift: false }),
            EditKeyOutcome::IgnoredByIme
        );
        assert_eq!(ws.handle_edit_key(EditKey::Escape), EditKeyOutcome::IgnoredByIme);
        assert_eq!(ws.handle_edit_key(EditKey::Arrow(MoveDir::Down)), EditKeyOutcome::IgnoredByIme);
        assert_eq!(ws.active_cell(), Pos::new(1, 1));

        ws.on_input_changed("日本".into(), false, false);
        assert_eq!(ws.handle_edit_key(EditKey::Enter { shift: false }), EditKeyOutcome::Committed);
        assert!(!ws.is_editing());
        assert_eq!(ws.active_cell(), Pos::new(2, 1));
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(),
            Value::Text("日本".into())
        );
    }

    #[test]
    fn multi_book_undo_is_isolated() {
        let mut ws = WorkspaceState::new();
        ws.on_input_changed("100".into(), false, false);
        ws.commit_edit().unwrap();
        assert!(ws.doc().is_dirty());

        let b2 = ws.new_book().unwrap();
        assert_eq!(b2, 1);
        ws.on_input_changed("200".into(), false, false);
        ws.commit_edit().unwrap();
        ws.undo().unwrap();
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(), Value::Empty);

        ws.switch_book(0).unwrap();
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(),
            Value::Number(100.)
        );
        ws.undo().unwrap();
        assert!(!ws.doc().is_dirty());
    }

    #[test]
    fn cut_across_books_does_not_erase_unrelated_cell_in_target_book() {
        let mut ws = WorkspaceState::new();
        ws.on_input_changed("10".into(), false, false);
        ws.commit_edit().unwrap();
        ws.jump_to(0, Pos::new(1, 2)).unwrap();
        ws.on_input_changed("=A1*2".into(), false, false);
        ws.commit_edit().unwrap();
        // ブック A の B1 を切り取る。
        let tsv = ws.copy(true).unwrap();

        // ブック B の同じシート番号（0）・同じ場所 B1 に別の値を入れておく。
        ws.new_book().unwrap();
        ws.jump_to(0, Pos::new(1, 2)).unwrap();
        ws.on_input_changed("Bの元データ".into(), false, false);
        ws.commit_edit().unwrap();

        // ブック B の C3 へ貼る -> ブック B の B1 は消されない。
        ws.jump_to(0, Pos::new(3, 3)).unwrap();
        ws.paste_text(&tsv).unwrap();
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(1, 2))).unwrap(),
            Value::Text("Bの元データ".into())
        );
        assert_eq!(
            ws.notice.as_ref().map(|n| n.message.as_str()),
            Some("別のブックへは移動できないため、コピーとして貼り付けました")
        );
        assert!(ws.clipboard.is_some());

        // ブック A の元セルも残っている。
        ws.switch_book(0).unwrap();
        assert_eq!(
            ws.doc().read_book(|b| b.formula(0, Pos::new(1, 2))).unwrap().as_deref(),
            Some("=A1*2")
        );
    }

    #[test]
    fn cut_to_another_sheet_moves_cells_and_references() {
        let mut ws = WorkspaceState::new();
        let set = |ws: &mut WorkspaceState, at: Pos, text: &str| {
            ws.jump_to(0, at).unwrap();
            ws.on_input_changed(text.into(), false, false);
            ws.commit_edit().unwrap();
        };
        set(&mut ws, Pos::new(1, 1), "50");
        set(&mut ws, Pos::new(1, 3), "=A1*2");
        ws.jump_to(0, Pos::new(1, 1)).unwrap();
        let tsv = ws.copy(true).unwrap();

        assert_eq!(ws.add_sheet().unwrap(), 1);
        ws.jump_to(1, Pos::new(2, 2)).unwrap();
        ws.paste_text(&tsv).unwrap();

        let value =
            |ws: &WorkspaceState, sheet, at| ws.doc().read_book(|b| b.value(sheet, at)).unwrap();
        assert_eq!(value(&ws, 1, Pos::new(2, 2)), Value::Number(50.));
        assert_eq!(value(&ws, 0, Pos::new(1, 1)), Value::Empty);
        // 元のセルを使っていた数式は、移った先を見る。
        let formula = ws.doc().read_book(|b| b.formula(0, Pos::new(1, 3))).unwrap().unwrap();
        assert_eq!(formula, "=Sheet2!B2*2");
        assert_eq!(value(&ws, 0, Pos::new(1, 3)), Value::Number(100.));
        assert!(ws.clipboard.is_none() && ws.notice.is_none());

        // 1回で戻る。
        ws.undo().unwrap();
        assert_eq!(value(&ws, 1, Pos::new(2, 2)), Value::Empty);
        assert_eq!(value(&ws, 0, Pos::new(1, 1)), Value::Number(50.));
    }

    #[test]
    fn cut_does_not_erase_cells_that_changed_after_cutting() {
        let mut ws = WorkspaceState::new();
        let set = |ws: &mut WorkspaceState, row: u32, text: &str| {
            ws.jump_to(0, Pos::new(row, 1)).unwrap();
            ws.on_input_changed(text.into(), false, false);
            ws.commit_edit().unwrap();
        };
        set(&mut ws, 1, "上");
        set(&mut ws, 2, "切り取る");
        ws.jump_to(0, Pos::new(2, 1)).unwrap();
        let tsv = ws.copy(true).unwrap();
        // 上に1行入ると、切り取った場所には別の行が来る。
        ws.jump_to(0, Pos::new(1, 1)).unwrap();
        ws.insert_lines(Axis::Rows).unwrap();
        ws.jump_to(0, Pos::new(1, 3)).unwrap();
        ws.paste_text(&tsv).unwrap();

        let value =
            |row, column| ws.doc().read_book(|b| b.value(0, Pos::new(row, column))).unwrap();
        assert_eq!(value(1, 3), Value::Text("切り取る".into()));
        assert_eq!(value(2, 1), Value::Text("上".into()));
        assert_eq!(value(3, 1), Value::Text("切り取る".into()));
        assert!(ws.notice.is_some());
    }

    #[test]
    fn filtered_cut_does_not_erase_rows_that_moved_after_cutting() {
        for insert in [false, true] {
            let mut ws = WorkspaceState::new();
            for (row, text) in [(1, "見出し"), (2, "残す"), (3, "隠す"), (4, "残す"), (5, "下")]
            {
                ws.jump_to(0, Pos::new(row, 1)).unwrap();
                ws.on_input_changed(text.into(), false, false);
                ws.commit_edit().unwrap();
            }
            // 3行目を隠したときの切り取り。
            let area = Area { first: Pos::new(2, 1), last: Pos::new(4, 1) };
            let id = ws.doc().id;
            let hidden = std::collections::BTreeSet::from([3]);
            let clip =
                ws.doc().read_book(|b| copy_area_visible(b, id, 0, area, true, &hidden)).unwrap();
            assert_eq!(clip.source_rows, [2, 4]);
            let tsv = clip.tsv.clone();
            ws.clipboard = Some(clip);
            if insert {
                ws.jump_to(0, Pos::new(1, 1)).unwrap();
                ws.insert_lines(Axis::Rows).unwrap();
            }
            ws.jump_to(0, Pos::new(1, 3)).unwrap();
            ws.paste_text(&tsv).unwrap();
            let left = ws
                .doc()
                .read_book(|b| {
                    (1..=6).filter(|&r| b.value(0, Pos::new(r, 1)) != Value::Empty).count()
                })
                .unwrap();
            // 変わっていなければ2つ移り、行がずれていたら何も消さない。
            assert_eq!(left, if insert { 5 } else { 3 });
        }
    }

    #[test]
    fn closing_one_book_saves_again_when_edited_during_the_save() {
        let mut ws = WorkspaceState::new();
        let id = ws.doc().id;
        ws.on_input_changed("1".into(), false, false);
        ws.commit_edit().unwrap();
        let mut plan = ClosePlan::for_target(&ws, CloseTarget::Book(id));
        assert_eq!(plan.next_action(&ws), CloseAction::SaveBook(id));
        ws.doc_mut().mark_saved(Some(PathBuf::from("a.xlsx")), 1);
        ws.on_input_changed("2".into(), false, false);
        ws.commit_edit().unwrap();
        plan.on_saved(id);
        assert_eq!(plan.next_action(&ws), CloseAction::SaveBook(id));
    }
}
