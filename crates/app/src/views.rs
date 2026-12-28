//! 窓の骨組み。左に浮いたガラスのサイドバー、上に操作、中央に不透明な表、下に集計と案内。

mod dialogs;
mod files;
mod header;
mod sidebar;
mod status;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, ClickEvent, Context, Div, Entity, ExternalPaths,
    FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton, Role, SharedString, Stateful,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, div, prelude::*, px, size,
};

use crate::files::{FileJob, Storage, UnavailableStorage};
use crate::grid::batch::{MoveDir, PasteControl};
use crate::grid::state::{
    ClosePlan, CloseTarget, EditKey, EditKeyOutcome, EditOrigin, WorkspaceState,
};
use crate::grid::{
    self, GRID_CONTEXT, GridInteraction, GridMouseOutcome, WORKSPACE_CONTEXT, render_grid_canvas,
};
use crate::input::{self, Changed, TextInput};
use crate::settings::Settings;
use crate::theme::Theme;
use crate::widgets::{glyph, icon_button, motion};

pub(crate) const NAME: &str = "TableEditor";
/// 窓の端と、浮いた部品の間。
pub(crate) const EDGE: f32 = 12.;
pub(crate) const SIDEBAR: f32 = 184.;
pub(crate) const HEADER: f32 = 64.;
pub(crate) const ROW: f32 = 34.;

pub fn open(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(NAME.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(820.), px(480.))),
        ..Default::default()
    };
    let opening = cx.open_window(options, |window, cx| {
        let root = cx.new(|cx| Root::new(window, cx));
        let weak = root.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.on_should_close(window, cx)).unwrap_or(true)
        });
        root
    });
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            eprintln!("窓を開けない: {error}");
        }
    })
    .detach();
}

pub struct Root {
    pub(crate) settings: Settings,
    pub(crate) theme: Theme,
    pub(crate) workspace: WorkspaceState,
    pub(crate) grid: GridInteraction,
    pub(crate) grid_focus: FocusHandle,
    pub(crate) cell_input: Entity<TextInput>,
    pub(crate) formula_input: Entity<TextInput>,
    pub(crate) rename_input: Entity<TextInput>,
    pub(crate) renaming_sheet: Option<usize>,
    pub(crate) storage: Arc<dyn Storage>,
    pub(crate) file_job: Option<FileJob>,
    pub(crate) paste_control: Option<Arc<PasteControl>>,
    pub(crate) summary_cancel: Option<Arc<AtomicBool>>,
    pub(crate) options_open: bool,
    pub(crate) slider_held: bool,
    pub(crate) confirm_close: Option<CloseTarget>,
    pub(crate) close_plan: Option<ClosePlan>,
    pub(crate) force_close: bool,
    _subscriptions: Vec<Subscription>,
}

impl Root {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_storage(Arc::new(UnavailableStorage), window, cx)
    }

    pub fn with_storage(
        storage: Arc<dyn Storage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = Settings::load();
        let theme = Theme::current(&settings, window.appearance());
        let grid_focus = cx.focus_handle();
        let cell_input = cx.new(|cx| TextInput::new("", cx));
        let formula_input = cx.new(|cx| TextInput::new("数式または値を入力", cx));
        let rename_input = cx.new(|cx| TextInput::new("シート名", cx));

        let sub_cell = cx.subscribe_in(&cell_input, window, Self::on_cell_input_changed);
        let sub_formula = cx.subscribe_in(&formula_input, window, Self::on_formula_input_changed);

        window.focus(&grid_focus, cx);

        Self {
            settings,
            theme,
            workspace: WorkspaceState::new(),
            grid: GridInteraction::default(),
            grid_focus,
            cell_input,
            formula_input,
            rename_input,
            renaming_sheet: None,
            storage,
            file_job: None,
            paste_control: None,
            summary_cancel: None,
            options_open: false,
            slider_held: false,
            confirm_close: None,
            close_plan: None,
            force_close: false,
            _subscriptions: vec![sub_cell, sub_formula],
        }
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
        self.cell_input.update(cx, |c, cx| c.set_text_silent(&text, true, window, cx));
        cx.notify();
    }

    pub(crate) fn sync_inputs(&mut self, window: &Window, cx: &mut Context<Self>) {
        let text = self.workspace.active_cell_edit_text();
        self.formula_input.update(cx, |f, cx| f.set_text_silent(&text, true, window, cx));
        self.cell_input.update(cx, |c, cx| c.clear_silent(window, cx));
    }

    fn begin_in_cell_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.workspace.start_edit(EditOrigin::InCell);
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
    }

    fn handle_text_action(&mut self, key: EditKey, window: &mut Window, cx: &mut Context<Self>) {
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

    fn on_editor_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = &self.workspace.editing else { return };
        if edit.origin != EditOrigin::Overwrite || self.is_any_editor_composing(cx) {
            return;
        }
        let m = event.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        let dir = match event.keystroke.key.as_str() {
            "up" => MoveDir::Up,
            "down" => MoveDir::Down,
            "left" => MoveDir::Left,
            "right" => MoveDir::Right,
            _ => return,
        };
        cx.stop_propagation();
        if matches!(self.workspace.handle_edit_key(EditKey::Arrow(dir)), EditKeyOutcome::Committed)
        {
            self.finish_edit_and_focus_grid(window, cx);
        } else {
            cx.notify();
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

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme = Theme::current(&self.settings, window.appearance());
        self.refresh_summary_if_needed(window, cx);
        let theme = self.theme;
        let grid_canvas = render_grid_canvas(
            &self.workspace,
            &self.grid,
            &self.grid_focus,
            &self.cell_input,
            theme,
            cx,
        );

        let grid_container = div()
            .id("grid-area")
            .key_context(GRID_CONTEXT)
            .track_focus(&self.grid_focus)
            .flex_1()
            .min_h_0()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.line)
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_editor_key_down))
            .on_scroll(cx.listener(|this, event, _, cx| {
                this.grid.on_scroll(event, &mut this.workspace);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| {
                    this.renaming_sheet = None;
                    if this.workspace.is_editing() && this.workspace.commit_edit().is_err() {
                        cx.notify();
                        return;
                    }
                    match this.grid.on_mouse_down(event, &mut this.workspace) {
                        GridMouseOutcome::DoubleClickCell => this.begin_in_cell_edit(window, cx),
                        GridMouseOutcome::SelectionChanged => {
                            this.sync_inputs(window, cx);
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        }
                        GridMouseOutcome::FocusGrid => {
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        }
                        GridMouseOutcome::None => {}
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| {
                if this.grid.on_mouse_move(event, &mut this.workspace) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| {
                    if this.grid.on_mouse_up(event, &mut this.workspace) {
                        this.sync_inputs(window, cx);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| {
                    if this.grid.on_mouse_up(event, &mut this.workspace) {
                        this.sync_inputs(window, cx);
                        cx.notify();
                    }
                }),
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
            grid::TabNext => |t: &mut Self| t.workspace.doc_mut().sheet_view_mut().selection.step_tab(false),
            grid::TabPrev => |t: &mut Self| t.workspace.doc_mut().sheet_view_mut().selection.step_tab(true),
            grid::EnterNext => |t: &mut Self| t.workspace.doc_mut().sheet_view_mut().selection.step_enter(false),
            grid::EnterPrev => |t: &mut Self| t.workspace.doc_mut().sheet_view_mut().selection.step_enter(true),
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
            if let Err(err) = this.workspace.clear_selection() {
                this.workspace.set_error(err.to_string());
            } else {
                this.sync_inputs(w, cx);
            }
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &grid::Cancel, _, cx| {
            this.workspace.clipboard = None;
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
        .child(grid_canvas);

        div()
            .id("root")
            .key_context(WORKSPACE_CONTEXT)
            .relative()
            .size_full()
            .bg(theme.base)
            .text_color(theme.text)
            .text_size(px(13.5))
            .font_family("Yu Gothic UI")
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(path) = paths.paths().first() {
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
                    .left(px(EDGE * 2. + SIDEBAR))
                    .right(px(EDGE))
                    .top(px(HEADER))
                    .bottom(px(EDGE))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(self.formula_bar(cx))
                    .child(grid_container)
                    .child(self.status_bar(cx)),
            )
            .child(self.header(window, cx))
            .child(self.sidebar(cx))
            .when(self.options_open && self.confirm_close.is_none(), |d| d.child(self.options(cx)))
            .when_some(self.confirm_close, |d, target| d.child(self.close_dialog(target, cx)))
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

/// 見出しのある1行。
pub fn line(label: impl Into<SharedString>) -> Div {
    div()
        .min_h(px(40.))
        .flex()
        .items_center()
        .gap(px(16.))
        .child(div().w(px(84.)).flex_none().child(label.into()))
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
