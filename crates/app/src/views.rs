//! 窓の骨組み。左に機能の列と操作盤、上に操作、中央に不透明な表、下にシートの一覧と集計。

mod dialogs;
mod figures;
mod files;
mod filter_find;
mod formula;
mod functions;
mod header;
mod history;
mod macros;
mod notes;
mod overlay;
mod palette;
mod panels;
mod pivots;
mod pointing;
mod print;
mod rail;
mod rules;
#[cfg(test)]
mod screen_tests;
mod sharing;
mod status;
mod tables;
mod tabs;
mod writing;

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, ExternalPaths,
    FocusHandle, Focusable, FontWeight, KeyDownEvent, KeystrokeEvent, MouseButton, MouseDownEvent,
    Pixels, Point, Role, ScrollHandle, Stateful, Subscription, Task, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, size,
};
use rust_crisp_sheet_core::chart::ChartKind;
use rust_crisp_sheet_core::style::BorderKind;
use rust_crisp_sheet_io::backup::Found;

use crate::backups::Keeper;
use crate::files::{FileJob, SaveConsent, SaveQuestion};
use crate::grid::batch::{MoveDir, PasteControl};
use crate::grid::commands::search_commands;
use crate::grid::m4::{FilterCondKind, SidePanel};
use crate::grid::m5::{CheckPanel, CondEdit, FIELDS};
use crate::grid::sections::{Group, Section};
use crate::grid::state::{
    ClosePlan, CloseTarget, EditKey, EditKeyOutcome, EditOrigin, WorkspaceState,
};
use crate::grid::{
    self, GRID_CONTEXT, GridInteraction, GridMouseOutcome, Layers, WORKSPACE_CONTEXT,
    render_grid_canvas,
};
use crate::input::{self, Changed, TextInput};
use crate::settings::Settings;
use crate::theme::Theme;
use crate::widgets::{glyph, icon_button, motion};

pub(crate) const NAME: &str = "RustCrispSheet";
/// 窓の端と、浮いた部品の間。
pub(crate) const EDGE: f32 = 12.;
/// 機能の列の幅。
pub(crate) const RAIL: f32 = 64.;
/// 操作盤の幅。
pub(crate) const PANEL: f32 = 264.;
pub(crate) const HEADER: f32 = 64.;
pub(crate) const ROW: f32 = 34.;

/// 窓を1つ開く。`path` があれば、そのファイルも開く。
/// `shown` が偽なら、窓を画面に出さない（操作テストと速さの計測で使う）。
pub fn open_window(
    path: Option<PathBuf>,
    shown: bool,
    cx: &mut App,
) -> Task<gpui::Result<WindowHandle<Root>>> {
    let bounds = Bounds::centered(None, size(px(1360.), px(850.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(NAME.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(820.), px(480.))),
        focus: shown,
        show: shown,
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let root = cx.new(|cx| Root::new(window, cx));
        let weak = root.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.on_should_close(window, cx)).unwrap_or(true)
        });
        if let Some(path) = path {
            root.update(cx, |_, cx| {
                cx.defer_in(window, |this, window, cx| this.open_path(path, window, cx));
            });
        }
        root
    })
}

pub fn open(cx: &mut App) {
    // 「プログラムから開く」などで渡されたファイル。
    let given = std::env::args_os().nth(1).map(PathBuf::from);
    let opening = open_window(given.and_then(|path| std::path::absolute(path).ok()), true, cx);
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            eprintln!("窓を開けない: {error}");
        }
    })
    .detach();
}

/// 利用者の答えを待っている保存。
#[derive(Clone, Debug)]
pub(crate) struct PendingSave {
    pub doc_id: u64,
    pub path: PathBuf,
    pub question: SaveQuestion,
    /// この保存で、すでに答えたこと。
    pub consent: SaveConsent,
}

pub struct Root {
    pub(crate) settings: Settings,
    pub(crate) theme: Theme,
    pub(crate) workspace: WorkspaceState,
    pub(crate) grid: GridInteraction,
    pub(crate) grid_focus: FocusHandle,
    /// 確認や設定の画面を出している間の入力先。裏の表に文字やキーが届かないようにする。
    modal_focus: FocusHandle,
    modal_shown: bool,
    pub(crate) cell_input: Entity<TextInput>,
    pub(crate) formula_input: Entity<TextInput>,
    pub(crate) rename_input: Entity<TextInput>,
    pub(crate) palette_input: Entity<TextInput>,
    pub(crate) find_input: Entity<TextInput>,
    pub(crate) replace_input: Entity<TextInput>,
    pub(crate) filter_search_input: Entity<TextInput>,
    pub(crate) filter_val1_input: Entity<TextInput>,
    pub(crate) filter_val2_input: Entity<TextInput>,
    pub(crate) border_kind: BorderKind,
    pub(crate) renaming_sheet: Option<usize>,
    pub(crate) file_job: Option<FileJob>,
    pub(crate) paste_control: Option<Arc<PasteControl>>,
    pub(crate) summary_cancel: Option<Arc<AtomicBool>>,
    pub(crate) slider_held: bool,
    pub(crate) confirm_close: Option<CloseTarget>,
    pub(crate) close_plan: Option<ClosePlan>,
    /// 保存する前に確かめていること。
    pub(crate) confirm_save: Option<PendingSave>,
    pub(crate) force_close: bool,
    /// 操作盤の細かい設定で使い回す入力欄。
    pub(crate) field_inputs: [Entity<TextInput>; FIELDS],
    pub(crate) suggest_scroll: ScrollHandle,
    /// 操作のメニューを出しているシートと、その場所。
    pub(crate) sheet_menu: Option<(usize, Point<Pixels>)>,
    pub(crate) tab_scroll: ScrollHandle,
    writing_scroll: ScrollHandle,
    /// 広い文章欄で、最後に見せた行。
    writing_line: Option<usize>,
    /// 見出しの一覧を合わせたブックとシート。
    pub(crate) shown_sheet: (u64, usize),
    /// 最後に読めたシートの名前。
    pub(crate) known_sheets: RefCell<Vec<String>>,
    /// 開いている機能を、少し後で設定ファイルに書く処理。
    pub(crate) remember_task: Option<Task<()>>,
    pub(crate) keeper: Keeper,
    pub(crate) found_backups: Vec<Found>,
    pub(crate) backing_up: bool,
    /// 控えを止めるためのもの。編集に譲らない控えも、終わるときには止める。
    pub(crate) backup_watch: std::sync::Arc<rust_crisp_sheet_io::Watch>,
    pub(crate) backup_failed: bool,
    pub(crate) history: history::HistoryView,
    pub(crate) sharing: sharing::Sharing,
    pub(crate) macros: macros::MacroView,
    pub(crate) breakdown: Option<functions::Breakdown>,
    /// 打っている数式が、自分のセルを参照している。
    pub(crate) own_reference: bool,
    pub(crate) region: Option<pointing::Region>,
    pub(crate) formula: formula::FormulaView,
    /// 設定の「変更履歴に残す名前」と、版の名前の入力欄。
    pub(crate) user_input: Entity<TextInput>,
    pub(crate) version_input: Entity<TextInput>,
    pub(crate) notes: notes::NotesView,
    pub(crate) note_input: Entity<TextInput>,
    pub(crate) figure_input: Entity<TextInput>,
    pub(crate) figures: figures::FiguresView,
    pub(crate) name_input: Entity<TextInput>,
    pub(crate) refers_input: Entity<TextInput>,
    pub(crate) place_input: Entity<TextInput>,
    pub(crate) table_input: Entity<TextInput>,
    pub(crate) table_naming: Option<tables::TableNaming>,
    pub(crate) pivots: pivots::PivotView,
    pub(crate) pivot_source_input: Entity<TextInput>,
    pub(crate) pivot_place_input: Entity<TextInput>,
    pub(crate) pivot_find_input: Entity<TextInput>,
    pub(crate) print: Option<print::PrintView>,
    /// 印刷の倍率。
    pub(crate) print_input: Entity<TextInput>,
    /// 「表」の操作盤のスクロール。
    pub(crate) table_scroll: gpui::ScrollHandle,
    /// 裏の処理のために読めず、数式バーを合わせられなかった。
    inputs_stale: bool,
    input_modes: InputModes,
    _subscriptions: Vec<Subscription>,
}

impl Root {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let theme = Theme::current(&settings, window.appearance());
        let grid_focus = cx.focus_handle();
        let cell_input = cx.new(|cx| TextInput::new("", cx).multiline());
        let formula_input = cx.new(|cx| TextInput::new("数式または値を入力", cx));
        let rename_input = cx.new(|cx| TextInput::new("シート名", cx));
        let palette_input = cx.new(|cx| TextInput::new("操作を名前やひらがなで探す…", cx));
        let find_input = cx.new(|cx| TextInput::new("検索する文字", cx));
        let replace_input = cx.new(|cx| TextInput::new("置換後の文字", cx));
        let filter_search_input = cx.new(|cx| TextInput::new("値を絞り込む…", cx));
        let filter_val1_input = cx.new(|cx| TextInput::new("比較する値", cx));
        let filter_val2_input = cx.new(|cx| TextInput::new("2つ目の値", cx));

        let sub_cell = cx.subscribe_in(&cell_input, window, Self::on_cell_input_changed);
        let sub_formula = cx.subscribe_in(&formula_input, window, Self::on_formula_input_changed);
        let sub_palette = cx.subscribe_in(&palette_input, window, Self::on_palette_input_changed);
        let sub_find = cx.subscribe_in(&find_input, window, Self::on_find_input_changed);
        let sub_replace = cx.subscribe_in(&replace_input, window, Self::on_replace_input_changed);
        let sub_fsearch =
            cx.subscribe_in(&filter_search_input, window, Self::on_filter_search_changed);
        let sub_fv1 = cx.subscribe_in(&filter_val1_input, window, Self::on_filter_val1_changed);
        let sub_fv2 = cx.subscribe_in(&filter_val2_input, window, Self::on_filter_val2_changed);

        window.focus(&grid_focus, cx);

        let user_input = cx.new(|cx| TextInput::new("Windows の利用者名", cx));
        let version_input = cx.new(|cx| TextInput::new("版の名前", cx));
        let note_input = cx.new(|cx| TextInput::new("コメントを入力", cx).multiline());
        let figure_input = cx.new(|cx| TextInput::new("文字を入力", cx).multiline());
        let name_input = cx.new(|cx| TextInput::new("名前（例：売上）", cx));
        let refers_input = cx.new(|cx| TextInput::new("範囲か値（例：A1:A10）", cx));
        let place_input = cx.new(|cx| TextInput::new("番地か名前", cx));
        user_input.update(cx, |input, cx| input.set_text_silent(&settings.user, true, window, cx));
        let sub_user = cx.subscribe_in(&user_input, window, Self::on_user_input_changed);

        let field_inputs = std::array::from_fn(|_| cx.new(|cx| TextInput::new("", cx)));
        let mut subscriptions = vec![
            sub_cell,
            sub_formula,
            sub_palette,
            sub_find,
            sub_replace,
            sub_fsearch,
            sub_fv1,
            sub_fv2,
            sub_user,
        ];
        for (index, input) in field_inputs.iter().enumerate() {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                move |this, input: &Entity<TextInput>, _: &Changed, _, cx| {
                    let text = input.read(cx).text().to_owned();
                    this.workspace.change_field(index, text);
                    cx.notify();
                },
            ));
        }
        let print_input = cx.new(|cx| TextInput::new("100", cx));
        subscriptions.push(cx.subscribe_in(&print_input, window, |this, _, _: &Changed, _, cx| {
            this.print_scale_typed(cx)
        }));
        // 表と入力欄の割り当てより先に、候補の一覧と編集中の矢印を扱う。
        let weak = cx.entity().downgrade();
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            crate::timing::input();
            let _ = weak.update(cx, |this, cx| this.on_keystroke(event, window, cx));
        }));
        // 編集中のカーソル移動で引数の案内を更新する。
        for input in [&cell_input, &formula_input] {
            subscriptions.push(cx.observe(input, |this, _, cx| {
                if this.workspace.is_editing() {
                    cx.notify();
                }
            }));
        }

        let folder = Settings::file_path().map(|path| path.with_file_name("backups"));
        let mut this = Self {
            settings,
            theme,
            workspace: WorkspaceState::new(),
            grid: GridInteraction::default(),
            grid_focus,
            modal_focus: cx.focus_handle(),
            modal_shown: false,
            cell_input,
            formula_input,
            rename_input,
            palette_input,
            find_input,
            replace_input,
            filter_search_input,
            filter_val1_input,
            filter_val2_input,
            border_kind: BorderKind::Thin,
            renaming_sheet: None,
            file_job: None,
            paste_control: None,
            summary_cancel: None,
            slider_held: false,
            confirm_close: None,
            close_plan: None,
            confirm_save: None,
            force_close: false,
            field_inputs,
            suggest_scroll: ScrollHandle::new(),
            sheet_menu: None,
            tab_scroll: ScrollHandle::new(),
            writing_scroll: ScrollHandle::new(),
            writing_line: None,
            shown_sheet: (0, 0),
            known_sheets: RefCell::default(),
            remember_task: None,
            keeper: Keeper::new(folder),
            found_backups: Vec::new(),
            backing_up: false,
            backup_watch: Default::default(),
            backup_failed: false,
            history: Default::default(),
            sharing: Default::default(),
            macros: Default::default(),
            breakdown: None,
            own_reference: false,
            region: None,
            formula: Default::default(),
            user_input,
            version_input,
            notes: Default::default(),
            note_input,
            figure_input,
            figures: figures::FiguresView::default(),
            name_input,
            refers_input,
            place_input,
            table_input: cx.new(|cx| TextInput::new("テーブルの名前", cx)),
            table_naming: None,
            pivots: pivots::PivotView::default(),
            pivot_source_input: cx.new(|cx| TextInput::new("シート名!A1:D20", cx)),
            pivot_place_input: cx.new(|cx| TextInput::new("F1", cx)),
            pivot_find_input: cx.new(|cx| TextInput::new("項目を探す", cx)),
            print: None,
            print_input,
            table_scroll: gpui::ScrollHandle::new(),
            inputs_stale: false,
            input_modes: InputModes::default(),
            _subscriptions: subscriptions,
        };
        this.open_first_detail();
        this.start_backups(window, cx);
        this.start_sharing(window, cx);
        this
    }

    /// 表の左端。操作盤を開いている間は、その右。
    fn table_left(&self) -> f32 {
        EDGE * 2. + RAIL + self.settings.section.map_or(0., |_| PANEL + EDGE)
    }

    /// 答えるまで、ほかの操作を受け付けない画面を出しているか。
    fn is_modal(&self) -> bool {
        self.confirm_close.is_some()
            || self.confirm_save.is_some()
            || self.workspace.merge_prompt.is_some()
            || !self.found_backups.is_empty()
            || self.is_macro_open()
            || self.print.is_some()
    }

    /// 確認の画面を出したときと閉じたときに、入力先を移す。
    fn update_modal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modal = self.is_modal();
        if modal == self.modal_shown {
            return;
        }
        self.modal_shown = modal;
        let focus = if modal {
            self.modal_focus.clone()
        } else if self.workspace.is_editing() {
            self.cell_input.focus_handle(cx)
        } else {
            self.grid_focus.clone()
        };
        window.focus(&focus, cx);
    }

    /// Esc で、確認の画面を何もせずに閉じる。
    fn dismiss_modal(&mut self, cx: &mut Context<Self>) {
        let asking = self.confirm_save.is_some()
            || self.confirm_close.is_some()
            || self.workspace.merge_prompt.is_some()
            || !self.found_backups.is_empty();
        if self.confirm_save.is_some() {
            self.cancel_save(cx);
        }
        // 流れ図の上に確認の画面があれば、上の1枚だけを閉じる。
        if !asking && self.print.is_some() {
            self.close_print(cx);
        } else if !asking {
            self.close_macro(cx);
        }
        self.confirm_close = None;
        self.workspace.merge_prompt = None;
        self.found_backups.clear();
        cx.notify();
    }

    // ---- 入力と編集の同期（P11） ----

    fn on_cell_input_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, composing) = {
            let view = input.read(cx);
            (view.text().to_owned(), view.is_composing())
        };
        let was_editing = self.workspace.is_editing();
        self.workspace.on_input_changed(text.clone(), composing, false);
        if let (Some(edit), Some(on)) = (&self.workspace.editing, crate::system::input_mode()) {
            self.input_modes.note((edit.doc_id, edit.sheet, edit.cell.column), on);
        }
        self.suggest_functions(input, cx);
        self.formula_input.update(cx, |f, cx| f.set_text_silent(&text, true, window, cx));
        if !was_editing {
            // 選択中のセルで打ち始めた直後にセル内入力欄へ移し、変換を途切れさせない。
            let focus = self.cell_input.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn on_formula_input_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, composing) = {
            let view = input.read(cx);
            (view.text().to_owned(), view.is_composing())
        };
        self.workspace.on_input_changed(text.clone(), composing, true);
        self.suggest_functions(input, cx);
        self.cell_input.update(cx, |c, cx| c.set_text_silent(&text, true, window, cx));
        cx.notify();
    }

    fn on_palette_input_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).text().to_owned();
        self.workspace.palette.set_query(text);
        cx.notify();
    }

    fn on_find_input_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).text().to_owned();
        self.workspace.find_replace.query = text;
        self.workspace.find_replace.status = None;
        self.workspace.refresh_find();
        cx.notify();
    }

    fn on_replace_input_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.find_replace.replacement = input.read(cx).text().to_owned();
        cx.notify();
    }

    fn on_filter_search_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).text().to_owned();
        if let Some(p) = &mut self.workspace.filter_panel {
            p.search = text;
        }
        cx.notify();
    }

    fn on_filter_val1_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).text().to_owned();
        if let Some(p) = &mut self.workspace.filter_panel {
            match p.cond_kind {
                FilterCondKind::Number => p.num_val = text,
                FilterCondKind::Text => p.text_val = text,
                FilterCondKind::TopBottom => p.top_count = text,
                _ => {}
            }
            p.error = None;
        }
        cx.notify();
    }

    fn on_filter_val2_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).text().to_owned();
        if let Some(p) = &mut self.workspace.filter_panel {
            p.num_val2 = text;
            p.error = None;
        }
        cx.notify();
    }

    /// 打ちかけの関数名の候補を出す。
    fn suggest_functions(&mut self, input: &Entity<TextInput>, cx: &App) {
        let input = input.read(cx);
        if input.is_composing() || self.workspace.writing {
            self.workspace.suggest = None;
        } else {
            self.workspace.update_functions(input.text(), input.cursor_offset());
            self.show_suggest();
        }
    }

    /// ポップアップを開いたときの内容を、入力欄に写す。
    pub(crate) fn sync_fields(&mut self, window: &Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.workspace.fields_loaded) {
            for (input, text) in self.field_inputs.iter().zip(&self.workspace.fields) {
                input.update(cx, |input, cx| input.set_text_silent(text, true, window, cx));
            }
        }
    }

    /// 候補の一覧を出している間と、セルの編集中のキー。ほかの割り当てより先に受け取る。
    fn on_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_modal() || self.workspace.palette.open || self.is_any_editor_composing(cx) {
            return;
        }
        let key = event.keystroke.key.as_str();
        if self.on_note_key(key, event.keystroke.modifiers, window, cx) {
            cx.stop_propagation();
            return;
        }
        let in_cell = self.cell_input.focus_handle(cx).is_focused(window);
        let in_bar = self.formula_input.focus_handle(cx).is_focused(window);
        let in_grid = self.grid_focus.is_focused(window);
        if !in_cell && !in_bar && !in_grid {
            return;
        }
        self.formula.stop();
        self.pivots.stop();
        self.stop_region(cx);
        let m = event.keystroke.modifiers;
        let plain = !m.control && !m.alt && !m.platform && !m.shift;
        if !in_grid
            && self.workspace.is_editing()
            && self.on_writing_key(key, m, in_cell, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if plain && self.workspace.suggest.is_some() {
            let list = !self.workspace.is_editing();
            let picked = self.workspace.suggest.as_ref().is_some_and(|s| s.picked);
            let taken = match key {
                "up" => self.workspace.move_suggest(-1),
                "down" => self.workspace.move_suggest(1),
                "escape" => self.workspace.suggest.take().is_some(),
                "tab" => {
                    self.accept_suggest(None, window, cx);
                    true
                }
                "enter" if list => {
                    self.accept_suggest(None, window, cx);
                    true
                }
                "enter" if picked => {
                    let commit = self.workspace.suggest.as_ref().is_some_and(|s| s.is_guess(None));
                    self.accept_suggest(None, window, cx);
                    if commit
                        && self.workspace.handle_edit_key(EditKey::Enter { shift: false })
                            == EditKeyOutcome::Committed
                    {
                        self.finish_edit_and_focus_grid(window, cx);
                    }
                    true
                }
                _ => false,
            };
            if taken {
                self.show_suggest();
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if in_grid || !self.workspace.is_editing() {
            return;
        }
        // 広げた欄では、Ctrl と上下はいつも行の間を動く。
        if m.control && !m.alt && self.move_between_rows(key, m.shift, window, cx)
            || self.on_point_key(key, m, window, cx)
            || !m.alt && self.move_between_rows(key, m.shift, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self.workspace.suggest.is_some() && matches!(key, "left" | "right" | "home" | "end") {
            self.workspace.suggest = None;
            cx.notify();
        }
        // 行が分かれていれば、上下は行の間を動く。どれも入力欄が受け取る。
        let input = self.cell_input.read(cx);
        let lines = in_cell && (input.line_count() > 1 || input.text().contains('\n'));
        if lines && !m.control && matches!(key, "up" | "down") {
            return;
        }
        if in_cell && m.control && matches!(key, "home" | "end") {
            return;
        }
        let dir = match key {
            "up" => MoveDir::Up,
            "down" => MoveDir::Down,
            "left" => MoveDir::Left,
            "right" => MoveDir::Right,
            // 編集中に、表の割り当てで選択だけを動かさない。
            "pageup" | "pagedown" => return cx.stop_propagation(),
            "home" | "end" | "d" | "r" if m.control => return cx.stop_propagation(),
            _ => return,
        };
        // 左右は文字の中を動く。上下は、1行なら確定して隣のセルへ移る。
        let sideways = matches!(dir, MoveDir::Left | MoveDir::Right);
        if plain && !sideways {
            cx.stop_propagation();
            if self.workspace.handle_edit_key(EditKey::Arrow(dir)) == EditKeyOutcome::Committed {
                self.finish_edit_and_focus_grid(window, cx);
            } else {
                cx.notify();
            }
        } else if !sideways || m.control {
            cx.stop_propagation();
        }
    }

    pub(crate) fn sync_inputs(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.inputs_stale = self.workspace.doc().read_book(|_| ()).is_none();
        let text = self.workspace.active_cell_edit_text();
        self.formula_input.update(cx, |f, cx| f.set_text_silent(&text, true, window, cx));
        self.cell_input.update(cx, |c, cx| c.clear_silent(window, cx));
    }

    /// 保留した入力を反映し、入力欄を合わせる。ほかのセルを編集中なら、入力欄には触れない。
    pub(crate) fn flush_pending_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        let was_editing = self.workspace.is_editing();
        let result = self.workspace.flush_pending_commits();
        if was_editing || result == Ok(0) {
            return result;
        }
        // 反映できなかった入力は、直せるように編集欄へ戻す。
        if let Some(text) = self.workspace.editing.as_ref().map(|edit| edit.text.clone()) {
            self.cell_input.update(cx, |c, cx| c.set_text_silent(&text, true, window, cx));
            self.formula_input.update(cx, |f, cx| f.set_text_silent(&text, true, window, cx));
            let focus = self.cell_input.focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.sync_inputs(window, cx);
        }
        result
    }

    fn begin_in_cell_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.is_editing() {
            return;
        }
        let Some(text) = self.workspace.start_edit(EditOrigin::InCell) else {
            cx.notify();
            return;
        };
        self.cell_input.update(cx, |c, cx| c.set_text_silent(&text, true, window, cx));
        self.formula_input.update(cx, |f, cx| f.set_text_silent(&text, true, window, cx));
        let focus = self.cell_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn finish_edit_and_focus_grid(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.grid.ensure_active_visible(&mut self.workspace);
        self.sync_inputs(window, cx);
        window.focus(&self.grid_focus, cx);
        cx.notify();
    }

    fn finish_extend_and_focus_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.grid.ensure_focus_visible(&mut self.workspace);
        self.sync_inputs(window, cx);
        window.focus(&self.grid_focus, cx);
        cx.notify();
    }

    fn is_any_editor_composing(&self, cx: &App) -> bool {
        self.workspace.is_composing()
            || self.cell_input.read(cx).is_composing()
            || self.formula_input.read(cx).is_composing()
            || self.rename_input.read(cx).is_composing()
            || self.palette_input.read(cx).is_composing()
            || self.find_input.read(cx).is_composing()
            || self.replace_input.read(cx).is_composing()
            || self.filter_search_input.read(cx).is_composing()
            || self.filter_val1_input.read(cx).is_composing()
            || self.filter_val2_input.read(cx).is_composing()
            || self.user_input.read(cx).is_composing()
            || self.version_input.read(cx).is_composing()
            || self.note_input.read(cx).is_composing()
            || self.figure_input.read(cx).is_composing()
            || self.name_input.read(cx).is_composing()
            || self.refers_input.read(cx).is_composing()
            || self.table_input.read(cx).is_composing()
            || self.pivot_source_input.read(cx).is_composing()
            || self.pivot_place_input.read(cx).is_composing()
            || self.pivot_find_input.read(cx).is_composing()
            || self.place_input.read(cx).is_composing()
            || self.field_inputs.iter().any(|input| input.read(cx).is_composing())
    }

    fn handle_text_action(&mut self, key: EditKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.palette.open {
            if self.palette_input.read(cx).is_composing() {
                return;
            }
            match key {
                EditKey::Escape => self.close_command_palette(window, cx),
                EditKey::Enter { .. } => {
                    let is_busy = self.file_job.is_some() || self.paste_control.is_some();
                    let ctx = self.workspace.command_context(is_busy);
                    let matches = search_commands(&self.workspace.palette.query, &ctx);
                    let sel = self.workspace.palette.selected.min(matches.len().saturating_sub(1));
                    if let Some(m) = matches.get(sel) {
                        self.execute_command(m.entry.id, window, cx);
                    }
                }
                _ => {}
            }
            return;
        }
        if self.on_history_key(key, window, cx) {
            return;
        }
        if self.workspace.side_panel == Some(SidePanel::FindReplace)
            && (self.find_input.focus_handle(cx).is_focused(window)
                || self.replace_input.focus_handle(cx).is_focused(window))
        {
            if self.find_input.read(cx).is_composing() || self.replace_input.read(cx).is_composing()
            {
                return;
            }
            match key {
                EditKey::Escape => {
                    self.workspace.side_panel = None;
                    window.focus(&self.grid_focus, cx);
                    cx.notify();
                }
                EditKey::Enter { shift } => {
                    let res =
                        if shift { self.workspace.find_prev() } else { self.workspace.find_next() };
                    match res {
                        Ok(true) => {
                            self.grid.ensure_active_visible(&mut self.workspace);
                            self.sync_inputs(window, cx);
                        }
                        Ok(false) => {}
                        Err(err) => self.workspace.set_error(err.to_string()),
                    }
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        if self.workspace.side_panel == Some(SidePanel::Filter)
            && (self.filter_search_input.focus_handle(cx).is_focused(window)
                || self.filter_val1_input.focus_handle(cx).is_focused(window)
                || self.filter_val2_input.focus_handle(cx).is_focused(window))
        {
            if self.filter_search_input.read(cx).is_composing()
                || self.filter_val1_input.read(cx).is_composing()
                || self.filter_val2_input.read(cx).is_composing()
            {
                return;
            }
            match key {
                EditKey::Escape => {
                    self.workspace.side_panel = None;
                    self.workspace.filter_panel = None;
                    window.focus(&self.grid_focus, cx);
                    cx.notify();
                }
                EditKey::Enter { .. } => {
                    if let Err(msg) = self.workspace.apply_filter_panel() {
                        self.workspace.set_error(msg);
                    } else {
                        window.focus(&self.grid_focus, cx);
                    }
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        if let Some(index) =
            self.field_inputs.iter().position(|i| i.focus_handle(cx).is_focused(window))
        {
            if !self.field_inputs[index].read(cx).is_composing() {
                self.on_field_key(index, key, window, cx);
            }
            return;
        }
        if let Some(sheet_index) = self.renaming_sheet {
            if self.rename_input.read(cx).is_composing() {
                return;
            }
            match key {
                EditKey::Enter { .. } => {
                    let name = self.rename_input.read(cx).text().to_owned();
                    self.renaming_sheet = None;
                    if let Err(err) = self.workspace.rename_sheet(sheet_index, &name) {
                        self.workspace.set_error(err.to_string());
                    }
                    window.focus(&self.grid_focus, cx);
                    cx.notify();
                }
                EditKey::Escape => {
                    self.renaming_sheet = None;
                    window.focus(&self.grid_focus, cx);
                    cx.notify();
                }
                _ => {}
            }
            return;
        }
        if self.is_any_editor_composing(cx) {
            return;
        }
        if !self.workspace.is_editing() {
            if matches!(key, EditKey::Enter { .. } | EditKey::Escape) {
                window.focus(&self.grid_focus, cx);
                cx.notify();
            }
            return;
        }
        match self.workspace.handle_edit_key(key) {
            EditKeyOutcome::IgnoredByIme | EditKeyOutcome::PassToInput => {}
            EditKeyOutcome::Committed | EditKeyOutcome::Cancelled => {
                self.finish_edit_and_focus_grid(window, cx);
            }
            EditKeyOutcome::InvalidFormula => cx.notify(),
        }
    }

    fn on_workspace_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_modal() {
            if event.keystroke.key == "escape" {
                self.dismiss_modal(cx);
                cx.stop_propagation();
            } else if self.print_key(&event.keystroke.key, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if self.workspace.palette.open && !self.palette_input.read(cx).is_composing() {
            let m = event.keystroke.modifiers;
            if !m.control && !m.alt && !m.platform {
                match event.keystroke.key.as_str() {
                    "up" => {
                        let is_busy = self.file_job.is_some() || self.paste_control.is_some();
                        let len = search_commands(
                            &self.workspace.palette.query,
                            &self.workspace.command_context(is_busy),
                        )
                        .len()
                        .min(18);
                        self.workspace.palette.move_selection(-1, len);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    "down" => {
                        let is_busy = self.file_job.is_some() || self.paste_control.is_some();
                        let len = search_commands(
                            &self.workspace.palette.query,
                            &self.workspace.command_context(is_busy),
                        )
                        .len()
                        .min(18);
                        self.workspace.palette.move_selection(1, len);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    "escape" => {
                        cx.stop_propagation();
                        self.close_command_palette(window, cx);
                    }
                    _ => {}
                }
            }
        }
    }

    /// ポップアップの入力欄のキー。Enter で適用し、Tab で次の欄へ移る。
    fn on_field_key(
        &mut self,
        index: usize,
        key: EditKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            EditKey::Escape => {
                self.workspace.side_panel = None;
                window.focus(&self.grid_focus, cx);
            }
            EditKey::Enter { .. } => {
                // 直せるように、断られたときは欄に残す。理由はポップアップに出る。
                let done = match self.workspace.side_panel {
                    Some(SidePanel::Conditions) => self.workspace.apply_condition(),
                    Some(SidePanel::Validation) => self.workspace.apply_validation(),
                    Some(SidePanel::Chart) => self.workspace.apply_chart(),
                    _ => Ok(()),
                };
                self.sync_fields(window, cx);
                if done.is_ok() {
                    window.focus(&self.grid_focus, cx);
                }
            }
            EditKey::Tab { shift } => {
                let shown = self.shown_fields();
                if let Some(at) = shown.iter().position(|&field| field == index) {
                    let step = if shift { shown.len() - 1 } else { 1 };
                    let input = &self.field_inputs[shown[(at + step) % shown.len()]];
                    input.update(cx, |input, cx| input.select_whole(window, cx));
                    let focus = input.focus_handle(cx);
                    window.focus(&focus, cx);
                }
            }
            EditKey::Arrow(_) => {}
        }
        cx.notify();
    }

    /// 今のポップアップに出ている入力欄を、上から順に。
    fn shown_fields(&self) -> Vec<usize> {
        let ws = &self.workspace;
        match ws.side_panel {
            Some(SidePanel::Conditions) => {
                let edit = ws.condition_panel.as_ref().and_then(|panel| panel.edit.as_ref());
                edit.map(CondEdit::shown_fields).unwrap_or_default()
            }
            Some(SidePanel::Validation) => {
                ws.check_panel.as_ref().map(CheckPanel::shown_fields).unwrap_or_default()
            }
            Some(SidePanel::Chart) => {
                let pie = ws.selected_chart().is_some_and(|chart| chart.kind == ChartKind::Pie);
                (0..if pie { 2 } else { FIELDS }).collect()
            }
            _ => Vec::new(),
        }
    }
}

macro_rules! on_nav {
    ($el:expr, $cx:expr, $finish:ident, $( $act:ty => $body:expr ),* $(,)?) => {{
        let el = $el;
        $(
            let el = el.on_action($cx.listener(|this, _: &$act, w, cx| {
                ($body)(this);
                this.$finish(w, cx);
            }));
        )*
        el
    }};
}

/// 列ごとの、日本語入力のオンとオフ（P11）。開いている間だけ覚える。
#[derive(Default)]
struct InputModes {
    known: std::collections::HashMap<(u64, usize, u32), bool>,
    at: Option<(u64, usize, u32)>,
}

impl InputModes {
    /// その列で打ったときの状態を覚える。
    fn note(&mut self, column: (u64, usize, u32), on: bool) {
        self.known.insert(column, on);
    }

    /// 別の列に移ったら、前にその列で使った状態を返す。
    fn enter(&mut self, column: (u64, usize, u32)) -> Option<bool> {
        if self.at.replace(column) == Some(column) {
            return None;
        }
        self.known.get(&column).copied()
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::timing::frame(window);
        self.theme = Theme::current(&self.settings, window.appearance());
        // 裏の処理のために保留した入力を、使えるようになりしだい反映する。
        if !self.workspace.pending_commits.is_empty() {
            let _ = self.flush_pending_inputs(window, cx);
        }
        if self.inputs_stale
            && !self.workspace.is_editing()
            && self.workspace.doc().read_book(|_| ()).is_some()
        {
            self.sync_inputs(window, cx);
        }
        if self.grid_focus.is_focused(window) {
            let doc = self.workspace.doc();
            let at = (doc.id, doc.active_sheet, self.workspace.active_cell().column);
            if let Some(on) = self.input_modes.enter(at) {
                crate::system::set_input_mode(on);
            }
        }
        self.workspace.writing &= self.workspace.is_editing();
        grid::fit::fit_rows(self.workspace.doc_mut(), window);
        self.settle_panel(cx);
        self.settle_notes(window, cx);
        self.follow_pivot(window, cx);
        self.follow_sheet();
        self.sync_fields(window, cx);
        self.update_modal_focus(window, cx);
        self.settle_print(window, cx);
        self.settle_figures(window, cx);
        self.refresh_hidden_rows_if_needed(window, cx);
        self.refresh_summary_if_needed(window, cx);
        let theme = self.theme;
        let frames = self.dress_formula(window, cx);
        let mut above = self.chart_layer();
        above.extend(self.figure_layer());
        above.extend(self.figure_editor(cx));
        let grid_canvas = render_grid_canvas(
            &self.workspace,
            &self.grid,
            &self.grid_focus,
            &self.cell_input,
            theme,
            Layers { charts: above, frames },
            cx,
        );

        let grid_container = div()
            .id("grid-area")
            // コメントを打つ間は、Ctrl+Z などで表を変えない。
            .key_context(if self.is_writing_note(window, cx) { "Note" } else { GRID_CONTEXT })
            .track_focus(&self.grid_focus)
            .flex_1()
            .min_h_0()
            .relative()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.line)
            .overflow_hidden()
            .on_scroll(cx.listener(|this, event, _, cx| {
                this.grid.on_scroll(event, &mut this.workspace);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| {
                    this.renaming_sheet = None;
                    this.formula.stop();
                    this.pivots.stop();
                    this.stop_region(cx);
                    if this.point_down(event, window, cx) {
                        return;
                    }
                    let away = this.workspace.is_peeking();
                    if this.workspace.is_editing() && this.workspace.commit_edit().is_err() {
                        cx.notify();
                        return;
                    }
                    if away {
                        // 数式のあるシートへ戻ったので、押した所は選ばない。
                        window.prevent_default();
                        this.finish_edit_and_focus_grid(window, cx);
                        return;
                    }
                    match this.grid.on_mouse_down(event, &mut this.workspace) {
                        GridMouseOutcome::DoubleClickCell => this.begin_in_cell_edit(window, cx),
                        GridMouseOutcome::FilterButton(col) => {
                            this.open_filter_for_column(col, window, cx);
                        }
                        GridMouseOutcome::SelectionChanged => {
                            this.sync_inputs(window, cx);
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        }
                        GridMouseOutcome::DoubleClickChart => {
                            this.workspace.open_chart_panel();
                            this.sync_fields(window, cx);
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        }
                        GridMouseOutcome::DoubleClickFigure => {
                            window.focus(&this.grid_focus, cx);
                            this.open_section(Section::Chart, window, cx);
                            this.edit_figure_text(window, cx);
                            // 押した先（表）に、入力先を移させない。
                            window.prevent_default();
                            cx.notify();
                        }
                        GridMouseOutcome::Figure => {
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        }
                        outcome @ (GridMouseOutcome::FocusGrid | GridMouseOutcome::Chart) => {
                            if outcome == GridMouseOutcome::Chart
                                && this.settings.section == Some(Section::Chart)
                            {
                                this.workspace.open_chart_panel();
                            }
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        }
                        GridMouseOutcome::None => {}
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event, window, cx| this.open_cell_menu(event, window, cx)),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                this.hover_note(event.position, cx);
                if this.point_move(event, window, cx) {
                    return;
                }
                if this.grid.on_mouse_move(event, &mut this.workspace) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.release_mouse(event, window, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.release_mouse(event, window, cx)),
            );

        let grid_container = on_nav!(grid_container, cx, finish_edit_and_focus_grid,
            grid::MoveUp => |t: &mut Self| t.workspace.move_arrow(MoveDir::Up, false, false),
            grid::MoveDown => |t: &mut Self| t.workspace.move_arrow(MoveDir::Down, false, false),
            grid::MoveLeft => |t: &mut Self| t.workspace.move_arrow(MoveDir::Left, false, false),
            grid::MoveRight => |t: &mut Self| t.workspace.move_arrow(MoveDir::Right, false, false),
            grid::JumpUp => |t: &mut Self| t.workspace.move_arrow(MoveDir::Up, false, true),
            grid::JumpDown => |t: &mut Self| t.workspace.move_arrow(MoveDir::Down, false, true),
            grid::JumpLeft => |t: &mut Self| t.workspace.move_arrow(MoveDir::Left, false, true),
            grid::JumpRight => |t: &mut Self| t.workspace.move_arrow(MoveDir::Right, false, true),
            grid::TabNext => |t: &mut Self| t.workspace.step_tab(false),
            grid::TabPrev => |t: &mut Self| t.workspace.step_tab(true),
            grid::EnterNext => |t: &mut Self| t.workspace.step_enter(false),
            grid::EnterPrev => |t: &mut Self| t.workspace.step_enter(true),
            grid::Home => |t: &mut Self| t.workspace.move_home(false, false),
            grid::CtrlHome => |t: &mut Self| t.workspace.move_home(false, true),
            grid::CtrlEnd => |t: &mut Self| t.workspace.move_ctrl_end(false),
            grid::PageUp => |t: &mut Self| { let r = t.grid.page_rows(); t.workspace.move_page(false, r, false); },
            grid::PageDown => |t: &mut Self| { let r = t.grid.page_rows(); t.workspace.move_page(true, r, false); },
        );

        let grid_container = on_nav!(grid_container, cx, finish_extend_and_focus_grid,
            grid::SelectUp => |t: &mut Self| t.workspace.move_arrow(MoveDir::Up, true, false),
            grid::SelectDown => |t: &mut Self| t.workspace.move_arrow(MoveDir::Down, true, false),
            grid::SelectLeft => |t: &mut Self| t.workspace.move_arrow(MoveDir::Left, true, false),
            grid::SelectRight => |t: &mut Self| t.workspace.move_arrow(MoveDir::Right, true, false),
            grid::SelectJumpUp => |t: &mut Self| t.workspace.move_arrow(MoveDir::Up, true, true),
            grid::SelectJumpDown => |t: &mut Self| t.workspace.move_arrow(MoveDir::Down, true, true),
            grid::SelectJumpLeft => |t: &mut Self| t.workspace.move_arrow(MoveDir::Left, true, true),
            grid::SelectJumpRight => |t: &mut Self| t.workspace.move_arrow(MoveDir::Right, true, true),
            grid::SelectHome => |t: &mut Self| t.workspace.move_home(true, false),
            grid::SelectCtrlHome => |t: &mut Self| t.workspace.move_home(true, true),
            grid::SelectCtrlEnd => |t: &mut Self| t.workspace.move_ctrl_end(true),
            grid::SelectPageUp => |t: &mut Self| { let r = t.grid.page_rows(); t.workspace.move_page(false, r, true); },
            grid::SelectPageDown => |t: &mut Self| { let r = t.grid.page_rows(); t.workspace.move_page(true, r, true); },
        )
        .on_action(cx.listener(|this, _: &grid::EditCell, w, cx| this.begin_in_cell_edit(w, cx)))
        .on_action(cx.listener(|this, _: &grid::ClearCells, w, cx| {
            let removed = match this.workspace.remove_figure() {
                Ok(false) => this.workspace.remove_chart(),
                other => other,
            };
            let cleared = match removed {
                Ok(false) => this.workspace.clear_selection(),
                other => other.map(|_| ()),
            };
            if let Err(err) = cleared {
                this.workspace.set_error(err.to_string());
            } else {
                this.sync_inputs(w, cx);
            }
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &grid::Cancel, _, cx| {
            this.escape_grid();
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &grid::Copy, _, cx| this.do_copy(false, cx)))
        .on_action(cx.listener(|this, _: &grid::Cut, _, cx| this.do_copy(true, cx)))
        .on_action(cx.listener(|this, _: &grid::Paste, w, cx| this.do_paste(w, cx)))
        .on_action(cx.listener(|this, _: &grid::FillDown, w, cx| {
            if let Err(err) = this.workspace.fill_down() {
                this.workspace.set_error(err.to_string());
            } else {
                this.sync_inputs(w, cx);
            }
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &grid::FillRight, w, cx| {
            if let Err(err) = this.workspace.fill_right() {
                this.workspace.set_error(err.to_string());
            } else {
                this.sync_inputs(w, cx);
            }
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &grid::OpenList, _, cx| this.toggle_list(cx)))
        .on_action(cx.listener(|this, _: &grid::Undo, w, cx| {
            if let Err(err) = this.workspace.undo() {
                this.workspace.set_error(err.to_string());
            } else {
                this.sync_inputs(w, cx);
            }
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &grid::Redo, w, cx| {
            if let Err(err) = this.workspace.redo() {
                this.workspace.set_error(err.to_string());
            } else {
                this.sync_inputs(w, cx);
            }
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &grid::SelectAll, w, cx| {
            let first = this.grid.first_visible_pos(&this.workspace);
            this.workspace.select_all(first);
            this.sync_inputs(w, cx);
            cx.notify();
        }))
        .child(grid_canvas)
        .children(self.cell_overlay(cx))
        .children(self.writing_panel(window, cx));

        // 操作盤を開いている間は、表をその右へ寄せる。
        let left = self.table_left();
        div()
            .id("root")
            // 確認の画面を出している間は、Ctrl+S などの割り当ても止める。
            .key_context(if self.is_modal() { "Modal" } else { WORKSPACE_CONTEXT })
            .relative()
            .size_full()
            .bg(theme.base)
            .text_color(theme.text)
            .text_size(px(13.5))
            .font_family("Yu Gothic UI")
            .on_key_down(cx.listener(Self::on_workspace_key_down))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.press_outside_note(event.position, cx);
            }))
            .on_mouse_move(cx.listener(|this, event, window, cx| {
                this.drag_formula_edge(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.drop_formula_edge(cx)),
            )
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
                    if figures::is_picture(path) {
                        this.drop_picture(path.clone(), window, cx);
                        return;
                    }
                    this.open_path(path.clone(), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &input::Enter, w, cx| {
                this.handle_text_action(EditKey::Enter { shift: false }, w, cx);
            }))
            .on_action(cx.listener(|this, _: &input::ShiftEnter, w, cx| {
                this.handle_text_action(EditKey::Enter { shift: true }, w, cx);
            }))
            .on_action(cx.listener(|this, _: &input::Next, w, cx| {
                this.handle_text_action(EditKey::Tab { shift: false }, w, cx);
            }))
            .on_action(cx.listener(|this, _: &input::Previous, w, cx| {
                this.handle_text_action(EditKey::Tab { shift: true }, w, cx);
            }))
            .on_action(cx.listener(|this, _: &input::Escape, w, cx| {
                this.handle_text_action(EditKey::Escape, w, cx);
            }))
            .on_action(cx.listener(|this, _: &grid::ToggleBold, w, cx| {
                if let Err(err) = this.workspace.toggle_bold() {
                    this.workspace.set_error(err.to_string());
                } else {
                    this.sync_inputs(w, cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &grid::ToggleItalic, w, cx| {
                if let Err(err) = this.workspace.toggle_italic() {
                    this.workspace.set_error(err.to_string());
                } else {
                    this.sync_inputs(w, cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &grid::ToggleUnderline, w, cx| {
                if let Err(err) = this.workspace.toggle_underline() {
                    this.workspace.set_error(err.to_string());
                } else {
                    this.sync_inputs(w, cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &grid::ToggleStrikethrough, w, cx| {
                if let Err(err) = this.workspace.toggle_strikethrough() {
                    this.workspace.set_error(err.to_string());
                } else {
                    this.sync_inputs(w, cx);
                }
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &grid::ToggleFormula, w, cx| this.toggle_formula(w, cx)),
            )
            .on_action(cx.listener(|this, _: &grid::OpenWriting, w, cx| this.open_writing(w, cx)))
            .on_action(cx.listener(|this, _: &grid::EditNote, w, cx| this.edit_note(w, cx)))
            .on_action(cx.listener(|this, _: &grid::Print, w, cx| this.open_print(w, cx)))
            .on_action(cx.listener(|this, _: &grid::MakeTable, w, cx| this.make_table(w, cx)))
            .on_action(cx.listener(|this, _: &grid::RefreshPivot, w, cx| this.refresh_pivot(w, cx)))
            .on_action(cx.listener(|this, _: &grid::ShowNames, w, cx| {
                this.show_group(Group::Names, w, cx);
            }))
            .on_action(cx.listener(|this, _: &grid::OpenFormat, w, cx| {
                this.toggle_section(Section::Text, w, cx);
            }))
            .on_action(cx.listener(|this, _: &grid::OpenFind, w, cx| {
                this.open_find_panel(false, w, cx);
            }))
            .on_action(cx.listener(|this, _: &grid::OpenReplace, w, cx| {
                this.open_find_panel(true, w, cx);
            }))
            .on_action(cx.listener(|this, _: &grid::ToggleFilter, _, cx| {
                if let Err(err) = this.workspace.toggle_filter() {
                    this.workspace.set_error(err.to_string());
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &grid::OpenCommandPalette, w, cx| {
                if this.workspace.palette.open {
                    this.close_command_palette(w, cx);
                } else {
                    this.open_command_palette(w, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &grid::Save, w, cx| {
                let id = this.workspace.doc().id;
                this.start_save_doc(id, false, w, cx);
            }))
            .on_action(cx.listener(|this, _: &grid::SaveAs, w, cx| {
                let id = this.workspace.doc().id;
                this.start_save_doc(id, true, w, cx);
            }))
            .on_action(cx.listener(|this, _: &grid::Open, w, cx| this.start_open_dialog(w, cx)))
            .on_action(cx.listener(|this, _: &grid::NewBook, w, cx| {
                if let Err(err) = this.workspace.new_book() {
                    this.workspace.set_error(err.to_string());
                } else {
                    this.sync_inputs(w, cx);
                    w.focus(&this.grid_focus, cx);
                }
                cx.notify();
            }))
            .child(
                div()
                    .absolute()
                    .left(px(left))
                    .right(px(EDGE))
                    .top(px(HEADER))
                    .bottom(px(EDGE))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(self.formula_bar(window, cx))
                    .child(grid_container)
                    .child(self.sheet_tabs(cx))
                    .child(self.status_bar(cx))
                    .children(
                        self.macro_page(window.viewport_size().width.as_f32() - left - EDGE, cx),
                    ),
            )
            .child(div().track_focus(&self.modal_focus))
            .child(self.header(window, cx))
            .child(self.rail(cx))
            .children(self.section_panel(cx))
            .children(self.sheet_menu(window, cx))
            .children(self.cell_menu(window, cx))
            .when(self.workspace.palette.open, |d| d.child(self.command_palette_overlay(cx)))
            .children(self.print_dialog(window, cx))
            .children(self.merge_dialog(cx))
            .when(!self.found_backups.is_empty(), |d| d.child(self.restore_dialog(cx)))
            .when_some(self.confirm_close, |d, target| d.child(self.close_dialog(target, cx)))
            .when_some(self.confirm_save.clone(), |d, save| d.child(self.save_dialog(save, cx)))
    }
}

/// 確認や設定の画面。ガラスではなく、不透明な面にする。
pub fn sheet(
    id: &'static str,
    title: &'static str,
    theme: &Theme,
    close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Dialog)
        .aria_label(title)
        .w(px(460.))
        .max_h_full()
        .overflow_y_scroll()
        .p(px(24.))
        .rounded(px(20.))
        .bg(theme.card)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .child(
            div()
                .pb(px(12.))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(icon_button("close", glyph::CLOSE, "閉じる", false, theme).on_click(close)),
        )
}

/// 後ろを暗くして、窓の中央に出す。
pub fn centered(id: &'static str, card: Stateful<Div>) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .p(px(EDGE * 2.))
        .occlude()
        .bg(gpui::black().opacity(0.22))
        .flex()
        .items_center()
        .justify_center()
        .child(
            card.with_animation("card", motion::ease(360), |d, part| d.mt(px(18. * (1. - part)))),
        )
        .with_animation(id, motion::ease(260), |d, part| d.opacity(part))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_mode_is_kept_for_each_column() {
        let mut modes = InputModes::default();
        let (name, count) = ((1, 0, 1), (1, 0, 2));
        assert_eq!(modes.enter(name), None);
        modes.note(name, true);
        assert_eq!(modes.enter(name), None);
        assert_eq!(modes.enter(count), None);
        modes.note(count, false);
        assert_eq!(modes.enter(name), Some(true));
        assert_eq!(modes.enter(count), Some(false));
    }
}
