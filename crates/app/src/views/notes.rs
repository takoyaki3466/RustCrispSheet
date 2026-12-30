//! コメントと名前の画面。付ける欄、重ねたときの表示、セルのメニュー、操作盤の一覧。

use std::cell::Cell as StdCell;
use std::rc::Rc;

use gpui::{
    AnimationExt as _, AnyElement, Bounds, ClickEvent, Context, Entity, Focusable, FontWeight,
    Modifiers, MouseButton, MouseDownEvent, Pixels, Point, Role, Window, canvas, deferred, div,
    prelude::*, px,
};
use rust_crisp_sheet_core::Area;
use rust_crisp_sheet_core::address::Pos;
use rust_crisp_sheet_core::names::NameInfo;
use rust_crisp_sheet_core::note::Note;

use crate::grid::commands::CommandId;
use crate::grid::document::Selection;
use crate::grid::geometry::{COL_HEADER_HEIGHT, ROW_HEADER_WIDTH};
use crate::grid::sections::{Group, Section};
use crate::input::TextInput;
use crate::views::history::quiet;
use crate::views::panels::chip;
use crate::views::rail::wide_button;
use crate::views::{EDGE, Root};
use crate::widgets::{button, choices, glyph, icon, icon_button, input_box, motion};

const NOTE_WIDTH: f32 = 280.;
const NOTE_HEIGHT: f32 = 172.;
const MENU: f32 = 220.;
const MENU_ROW: f32 = 32.;
/// 一覧に出す数。これより多いときは、数だけを知らせる。
const PAGE: usize = 200;

/// コメントを打っている所。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NoteEdit {
    doc: u64,
    sheet: usize,
    at: Pos,
    before: Option<Note>,
    /// 付けられなかった。直すか閉じるまで、自動では付け直さない。
    failed: bool,
}

/// 名前を付けるか変えている所。
#[derive(Clone, Debug)]
pub(crate) struct NameEdit {
    doc: u64,
    old: Option<NameInfo>,
    /// `refers` にシートの名前がないときのシート。
    sheet: usize,
    /// このシートだけで使う。
    local: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct NotesView {
    pub(crate) note: Option<NoteEdit>,
    pub(crate) hover: Option<Pos>,
    /// コメントの欄を描いた所。
    card: Rc<StdCell<Bounds<Pixels>>>,
    pub(crate) menu: Option<Point<Pixels>>,
    pub(crate) name: Option<NameEdit>,
    /// 消してよいか確かめている名前と、使っている数式の数。
    pub(crate) deleting: Option<(String, Option<usize>, usize)>,
    /// 番地の欄に打っている。
    pub(crate) naming: bool,
}

impl Root {
    fn sheet_name(&self, sheet: usize) -> Option<String> {
        let doc = self.workspace.doc();
        doc.read_book(|book| book.sheet_names().nth(sheet).map(str::to_owned)).flatten()
    }

    fn current_note(&self, at: Pos) -> Option<Note> {
        let doc = self.workspace.doc();
        doc.read_book(|book| book.notes(doc.active_sheet).get(&at).cloned()).flatten()
    }

    /// コメントを付ける所。結合したセルでは左上。
    fn note_cell(&self) -> Pos {
        let doc = self.workspace.doc();
        let at = self.workspace.active_cell();
        let origin = doc.read_book(|book| book.merges(doc.active_sheet).find(at));
        origin.flatten().map_or(at, |area| area.first)
    }

    pub(crate) fn edit_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_modal() || self.is_any_editor_composing(cx) || !self.leave_edit(window, cx) {
            return;
        }
        if !self.commit_note(cx) {
            return;
        }
        let at = self.note_cell();
        let doc = self.workspace.doc();
        let (doc_id, sheet) = (doc.id, doc.active_sheet);
        if doc.read_book(|_| ()).is_none() {
            self.workspace.set_error("保存中のため変更できません");
            cx.notify();
            return;
        }
        let before = self.current_note(at);
        if before.as_ref().is_some_and(|note| note.thread) {
            self.workspace.set_info("返信つきのコメントは、見るだけで変えられません");
            cx.notify();
            return;
        }
        self.grid.ensure_active_visible(&mut self.workspace);
        self.notes.hover = None;
        let text = before.as_ref().map(|note| note.text.clone()).unwrap_or_default();
        self.note_input.update(cx, |input, cx| input.set_text_silent(&text, true, window, cx));
        window.focus(&self.note_input.focus_handle(cx), cx);
        self.notes.note = Some(NoteEdit { doc: doc_id, sheet, at, before, failed: false });
        cx.notify();
    }

    /// 打ったコメントを付ける。付けられなければ、欄を残して `false`。
    pub(crate) fn commit_note(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.commit_figure_text(cx) {
            return false;
        }
        let Some(edit) = self.notes.note.clone() else { return true };
        let text = self.note_input.read(cx).text().trim_end().to_owned();
        let author = edit.before.as_ref().map(|note| note.author.clone());
        let author = author.unwrap_or_else(|| self.settings.user_name());
        let note = (!text.is_empty()).then_some(Note { author, text, thread: false });
        cx.notify();
        if note == edit.before {
            self.notes.note = None;
            return true;
        }
        self.workspace.wait_for_background();
        let Some(index) = self.workspace.doc_index_by_id(edit.doc) else {
            self.notes.note = None;
            return true;
        };
        let doc = &mut self.workspace.docs[index];
        match doc.write_book(|book| book.set_note(edit.sheet, edit.at, note)) {
            Some(Ok(_)) => {
                self.notes.note = None;
                return true;
            }
            Some(Err(error)) => self.workspace.set_error(error.to_string()),
            None => self.workspace.set_error("保存中のため変更できません"),
        }
        self.notes.note = Some(NoteEdit { failed: true, ..edit });
        false
    }

    /// 欄の外を押したら、押した所の操作より先に付ける。
    pub(crate) fn press_outside_note(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.press_outside_figure_text(at, cx);
        if self.notes.note.is_some() && !self.notes.card.get().contains(&at) {
            self.commit_note(cx);
        }
    }

    pub(crate) fn is_writing_note(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.notes.note.is_some() && self.note_input.focus_handle(cx).is_focused(window)
            || self.is_writing_figure(window, cx)
    }

    pub(crate) fn delete_note(&mut self, cx: &mut Context<Self>) {
        self.notes.note = None;
        let at = self.note_cell();
        if let Err(error) = self.workspace.commit_before_action() {
            self.workspace.set_error(error.to_string());
            cx.notify();
            return;
        }
        let sheet = self.workspace.doc().active_sheet;
        match self.workspace.doc_mut().write_book(|book| book.set_note(sheet, at, None)) {
            Some(Ok(_)) => {}
            Some(Err(error)) => self.workspace.set_error(error.to_string()),
            None => self.workspace.set_error("保存中のため変更できません"),
        }
        cx.notify();
    }

    /// 欄の外を押すかキーで離れたら、打ったコメントを付ける。描く前に呼ぶ。
    pub(crate) fn settle_notes(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.settle_figure_text(window, cx);
        let doc = self.workspace.doc();
        let here = (doc.id, doc.active_sheet);
        if let Some(edit) = &self.notes.note {
            let away = !self.note_input.focus_handle(cx).is_focused(window);
            if (away || (edit.doc, edit.sheet) != here) && !edit.failed {
                self.commit_note(cx);
            }
        }
        if self.notes.name.as_ref().is_some_and(|edit| edit.doc != here.0) {
            self.notes.name = None;
        }
        if self.table_naming.is_some() && !self.table_input.focus_handle(cx).is_focused(window) {
            self.table_naming = None;
        }
        if self.notes.naming && !self.place_input.focus_handle(cx).is_focused(window) {
            self.notes.naming = false;
        }
    }

    /// コメントと名前の入力欄でのキー。`true` なら扱った。
    pub(crate) fn on_note_key(
        &mut self,
        key: &str,
        held: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(taken) = self.on_pivot_key(key, window, cx) {
            return taken;
        }
        let focused = |input: &Entity<TextInput>| input.focus_handle(cx).is_focused(window);
        if focused(&self.note_input) && self.notes.note.is_some() {
            match key {
                "enter" if held.control => {
                    if self.commit_note(cx) {
                        window.focus(&self.grid_focus, cx);
                    }
                }
                "enter" => {
                    self.note_input.update(cx, |input, cx| input.insert_newline(window, cx));
                }
                "escape" => {
                    self.notes.note = None;
                    window.focus(&self.grid_focus, cx);
                }
                "tab" => {}
                _ => return false,
            }
        } else if focused(&self.figure_input) && self.figures.text.is_some() {
            match key {
                "enter" if held.control => {
                    if self.commit_figure_text(cx) {
                        window.focus(&self.grid_focus, cx);
                    }
                }
                "enter" => {
                    self.figure_input.update(cx, |input, cx| input.insert_newline(window, cx));
                }
                "escape" => {
                    self.figures.text = None;
                    window.focus(&self.grid_focus, cx);
                }
                "tab" => {}
                _ => return false,
            }
        } else if focused(&self.table_input) {
            match key {
                "enter" => self.commit_table_name(window, cx),
                "escape" => {
                    self.table_naming = None;
                    window.focus(&self.grid_focus, cx);
                }
                _ => return false,
            }
        } else if focused(&self.place_input) {
            match key {
                "enter" => self.go_or_name(window, cx),
                "escape" => {
                    self.notes.naming = false;
                    window.focus(&self.grid_focus, cx);
                }
                _ => return false,
            }
        } else if self.notes.name.is_some()
            && (focused(&self.name_input) || focused(&self.refers_input))
        {
            match key {
                "enter" => self.commit_name(window, cx),
                "escape" => {
                    self.notes.name = None;
                    window.focus(&self.grid_focus, cx);
                }
                "tab" => {
                    let next = if focused(&self.name_input) {
                        &self.refers_input
                    } else {
                        &self.name_input
                    };
                    next.update(cx, |input, cx| input.select_whole(window, cx));
                    let focus = next.focus_handle(cx);
                    window.focus(&focus, cx);
                }
                _ => return false,
            }
        } else {
            return false;
        }
        cx.notify();
        true
    }

    /// マウスの下にコメントのあるセルがあれば覚える。
    pub(crate) fn hover_note(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let bounds = self.grid.bounds.get();
        let inside = bounds.contains(&at)
            && at.x - bounds.origin.x > px(ROW_HEADER_WIDTH)
            && at.y - bounds.origin.y > px(COL_HEADER_HEIGHT);
        let found = inside.then(|| self.grid.cell_at(&self.workspace, at)).filter(|at| {
            let doc = self.workspace.doc();
            doc.read_book(|book| book.notes(doc.active_sheet).contains_key(at)).unwrap_or(false)
        });
        if self.notes.hover != found {
            self.notes.hover = found;
            cx.notify();
        }
    }

    /// 表に重ねる、コメントの欄か中身。
    pub(crate) fn note_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let doc = self.workspace.doc();
        let edit = self.notes.note.as_ref();
        let edit = edit.filter(|edit| (edit.doc, edit.sheet) == (doc.id, doc.active_sheet));
        let at = edit.map(|edit| edit.at).or(self.notes.hover)?;
        let shown = if edit.is_none() { Some(self.current_note(at)?) } else { None };
        let (w, h) = self.grid.content_size();
        let rect = self.grid.area_rect(&self.workspace, Area::cell(at));
        let (right, bottom) = (ROW_HEADER_WIDTH + w, COL_HEADER_HEIGHT + h);
        // 右に入らなければ、左に出す。
        let mut left = rect.right() + 8.;
        if left + NOTE_WIDTH > right && rect.x - NOTE_WIDTH - 8. >= ROW_HEADER_WIDTH {
            left = rect.x - NOTE_WIDTH - 8.;
        }
        let left = left.min(right - NOTE_WIDTH - 4.).max(ROW_HEADER_WIDTH + 4.);
        let top = rect.y.min(bottom - NOTE_HEIGHT - 4.).max(COL_HEADER_HEIGHT + 4.);
        let card = div()
            .id("note")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(NOTE_WIDTH.min(w - 8.)))
            .p(px(12.))
            .rounded(px(12.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .text_size(px(13.))
            .flex()
            .flex_col()
            .gap(px(8.));
        if let Some(note) = shown {
            // 見せるだけの間は、下のセルを押せるままにする。
            let author = (!note.author.is_empty()).then_some(note.author);
            let text = note.text;
            let card = card
                .max_h(px((bottom - top - 4.).max(NOTE_HEIGHT)))
                .overflow_hidden()
                .children(author.map(|name| {
                    div().text_size(px(12.)).text_color(theme.sub).truncate().child(name)
                }))
                .child(div().child(text));
            return Some(deferred(card).into_any_element());
        }
        self.note_input.update(cx, |input, _| input.set_colors(theme.sub, theme.accent));
        let old = edit.is_some_and(|edit| edit.before.is_some());
        let place = self.notes.card.clone();
        let card = card
            .child(
                canvas(move |bounds, _, _| place.set(bounds), |_, (), _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .role(Role::Group)
            .aria_label("コメント")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.sub)
                    .child(format!("{at} のコメント（Ctrl+Enter で付ける）")),
            )
            .child(
                div()
                    .id("note-text")
                    .h(px(84.))
                    .overflow_y_scroll()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(9.))
                    .bg(theme.ink(0.05))
                    .line_height(px(20.))
                    .child(self.note_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(6.))
                    .when(old, |d| {
                        d.child(button("note-delete", "消す", false, &theme).on_click(cx.listener(
                            |this, _, window, cx| {
                                window.focus(&this.grid_focus, cx);
                                this.delete_note(cx);
                            },
                        )))
                    })
                    .child(button("note-cancel", "やめる", false, &theme).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.notes.note = None;
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        },
                    )))
                    .child(button("note-set", "付ける", true, &theme).on_click(cx.listener(
                        |this, _, window, cx| {
                            if this.commit_note(cx) {
                                window.focus(&this.grid_focus, cx);
                            }
                        },
                    ))),
            );
        Some(deferred(card).into_any_element())
    }

    // ---- セルのメニュー ----

    pub(crate) fn open_cell_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.grid.bounds.get();
        let inside = event.position.x - bounds.origin.x > px(ROW_HEADER_WIDTH)
            && event.position.y - bounds.origin.y > px(COL_HEADER_HEIGHT);
        // 数式を打っている間は、参照を選ぶ操作の邪魔をしない。
        if !inside || self.workspace.is_editing() || self.is_modal() {
            return;
        }
        let at = self.grid.cell_at(&self.workspace, event.position);
        if !self.workspace.selection_area().contains(at) {
            self.workspace.select_cell(at, false);
        }
        self.sync_inputs(window, cx);
        window.focus(&self.grid_focus, cx);
        self.sheet_menu = None;
        self.notes.hover = None;
        self.notes.menu = Some(event.position);
        cx.notify();
    }

    pub(crate) fn cell_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        use CommandId as C;
        let at = self.notes.menu?;
        let theme = self.theme;
        let note = self.current_note(self.note_cell());
        let mut items = vec![
            ("切り取り", C::Cut),
            ("コピー", C::Copy),
            ("貼り付け", C::Paste),
            ("行を挿入", C::InsertRows),
            ("列を挿入", C::InsertCols),
            ("行を削除", C::DeleteRows),
            ("列を削除", C::DeleteCols),
        ];
        match note {
            None => items.push(("コメントを付ける", C::EditNote)),
            Some(note) if !note.thread => {
                items.push(("コメントを直す", C::EditNote));
                items.push(("コメントを消す", C::DeleteNote));
            }
            Some(_) => {}
        }
        items.push(("名前を付ける", C::AddName));
        let size = window.viewport_size();
        let height = items.len() as f32 * MENU_ROW + 12.;
        let left = at.x.as_f32().min(size.width.as_f32() - MENU - EDGE).max(EDGE);
        let top = at.y.as_f32().min(size.height.as_f32() - height - EDGE).max(EDGE);
        let hover = theme.ink(0.05);
        let menu = div()
            .id("cell-menu")
            .role(Role::Menu)
            .aria_label("セルの操作")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(MENU))
            .p(px(5.))
            .rounded(px(12.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.notes.menu = None;
                cx.notify();
            }))
            .children(items.into_iter().map(|(label, id)| {
                div()
                    .id(("cell-menu", id.number()))
                    .role(Role::MenuItem)
                    .aria_label(label)
                    .h(px(MENU_ROW))
                    .px(px(10.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.notes.menu = None;
                        this.execute_command(id, window, cx);
                        cx.notify();
                    }))
            }))
            .with_animation("cell-menu-in", motion::ease(200), |d, part| d.opacity(part));
        Some(menu.into_any_element())
    }

    // ---- 番地の欄 ----

    pub(crate) fn place_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        if self.notes.naming {
            return div()
                .w(px(130.))
                .flex_none()
                .flex()
                .child(input_box(&self.place_input, &theme, cx).h(px(28.)).px(px(6.)))
                .into_any_element();
        }
        let editing = self.workspace.editing.as_ref();
        let area = self.workspace.selection_area();
        let shown = match editing {
            Some(edit) => edit.cell.to_string(),
            None => self.name_of(area).unwrap_or_else(|| area.to_string()),
        };
        let hover = theme.ink(0.05);
        div()
            .id("place")
            .role(Role::Button)
            .aria_label(format!("{shown}　番地か名前を打って移る。新しい名前なら、範囲に付ける"))
            .w(px(82.))
            .h(px(26.))
            .flex_none()
            .flex()
            .items_center()
            .rounded(px(7.))
            .text_size(px(12.5))
            .font_family("BIZ UDGothic")
            .text_color(theme.sub)
            .when(editing.is_none(), |d| {
                d.cursor_pointer().hover(move |s| s.bg(hover)).on_click(cx.listener(
                    |this, _, window, cx| {
                        let text = this.workspace.selection_area().to_string();
                        this.place_input.update(cx, |input, cx| {
                            input.set_text_silent(&text, false, window, cx);
                            input.select_whole(window, cx);
                        });
                        this.notes.naming = true;
                        window.focus(&this.place_input.focus_handle(cx), cx);
                        cx.notify();
                    },
                ))
            })
            .child(div().min_w_0().truncate().child(shown))
            .into_any_element()
    }

    /// 選んでいる範囲にちょうど付いている名前。
    fn name_of(&self, area: Area) -> Option<String> {
        let doc = self.workspace.doc();
        let sheet = doc.active_sheet;
        doc.read_book(|book| {
            let mut names = book.name_list().into_iter();
            names.find(|name| name.area == Some((sheet, area))).map(|name| name.name)
        })
        .flatten()
    }

    /// 番地の欄に打ったもの。番地と、ある名前なら移り、新しい名前なら範囲に付ける。
    fn go_or_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.place_input.read(cx).text().trim().to_owned();
        let doc = self.workspace.doc();
        let sheet = doc.active_sheet;
        let names = doc.read_book(rust_crisp_sheet_core::Book::name_list).unwrap_or_default();
        let same = |name: &NameInfo| name.name.to_lowercase() == text.to_lowercase();
        let known = names
            .iter()
            .find(|name| same(name) && name.scope == Some(sheet))
            .or_else(|| names.iter().find(|name| same(name) && name.scope.is_none()));
        let place = Area::parse(&text.to_uppercase()).map(|area| (sheet, area));
        if let Some(place) = place.or_else(|| known.and_then(|name| name.area)) {
            self.show_area(place, window, cx);
        } else if known.is_some() {
            self.workspace.set_info("この名前は、範囲を指していません");
        } else if !text.is_empty() {
            let area = self.workspace.selection_area().to_string();
            let done = self.workspace.change_book(|book| book.add_name(&text, None, &area, sheet));
            if let Err(error) = done {
                self.workspace.set_error(error);
                return;
            }
            self.workspace.set_info(format!("{area} に「{text}」という名前を付けました"));
        }
        self.notes.naming = false;
        window.focus(&self.grid_focus, cx);
    }

    fn show_area(
        &mut self,
        (sheet, area): (usize, Area),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.workspace.jump_to(sheet, area.first) {
            self.workspace.set_error(error.to_string());
            return;
        }
        self.workspace.doc_mut().sheet_view_mut().selection = Selection::from_area(area);
        self.finish_edit_and_focus_grid(window, cx);
    }

    // ---- 操作盤 ----

    pub(crate) fn show_group(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.open_section(Section::Table, window, cx);
        self.settings.folded.retain(|folded| *folded != group);
        // 低い窓でも、開いた見出しが見えるようにする。
        if let Some(index) = Self::TABLE_GROUPS.iter().position(|known| *known == group) {
            self.table_scroll.scroll_to_item(index);
        }
        self.remember_view(cx);
        cx.notify();
    }

    pub(crate) fn notes_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let doc = self.workspace.doc();
        let sheet = doc.active_sheet;
        let (count, notes) = doc
            .read_book(|book| {
                let notes = book.notes(sheet);
                let first = notes.iter().take(PAGE).map(|(at, note)| (*at, note.clone()));
                (notes.len(), first.collect::<Vec<_>>())
            })
            .unwrap_or_default();
        let hover = theme.ink(0.05);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                wide_button("note-edit", "選んだセルのコメント", &theme)
                    .on_click(cx.listener(|this, _, window, cx| this.edit_note(window, cx))),
            )
            .when(count == 0, |d| d.child(quiet("このシートに、コメントはありません", theme.sub)))
            .children(notes.into_iter().enumerate().map(|(index, (at, note))| {
                let title = if note.author.is_empty() {
                    at.to_string()
                } else {
                    format!("{at}　{}", note.author)
                };
                let text = note.text.replace('\n', " ");
                div()
                    .id(("note-row", index))
                    .role(Role::Button)
                    .aria_label(format!("{title} {text}"))
                    .mx(px(-6.))
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_area((sheet, Area::cell(at)), window, cx);
                        this.notes.hover = Some(at);
                    }))
                    .child(div().truncate().text_size(px(12.5)).child(title))
                    .child(div().truncate().text_size(px(12.)).text_color(theme.sub).child(text))
            }))
            .when(count > PAGE, |d| {
                d.child(quiet(format!("ほかに {} 個あります", count - PAGE), theme.sub))
            })
            .into_any_element()
    }

    pub(crate) fn start_name(
        &mut self,
        old: Option<NameInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_edit(window, cx) {
            return;
        }
        self.show_group(Group::Names, window, cx);
        let doc = self.workspace.doc();
        let (doc_id, sheet) = (doc.id, doc.active_sheet);
        let refers = match &old {
            Some(old) => old.refers.clone(),
            None => {
                let name = self.sheet_name(sheet).unwrap_or_default();
                let sheet = rust_crisp_sheet_core::refs::quote_sheet(&name);
                format!("{sheet}!{}", self.workspace.selection_area())
            }
        };
        let name = old.as_ref().map(|old| old.name.clone()).unwrap_or_default();
        for (input, text) in [(&self.name_input, &name), (&self.refers_input, &refers)] {
            input.update(cx, |input, cx| input.set_text_silent(text, false, window, cx));
        }
        window.focus(&self.name_input.focus_handle(cx), cx);
        self.notes.deleting = None;
        self.notes.name = Some(NameEdit {
            doc: doc_id,
            local: old.as_ref().is_some_and(|old| old.scope.is_some()),
            sheet: old.as_ref().and_then(|old| old.scope).unwrap_or(sheet),
            old,
            error: None,
        });
        cx.notify();
    }

    fn commit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.notes.name.clone() else { return };
        let name = self.name_input.read(cx).text().trim().to_owned();
        let refers = self.refers_input.read(cx).text().to_owned();
        let done = self.workspace.change_book(|book| match &edit.old {
            Some(old) => book.change_name(&old.name, old.scope, &name, &refers, edit.sheet),
            None => book.add_name(&name, edit.local.then_some(edit.sheet), &refers, edit.sheet),
        });
        match done {
            Ok(()) => {
                self.notes.name = None;
                self.sync_inputs(window, cx);
                window.focus(&self.grid_focus, cx);
            }
            Err(error) => self.notes.name = Some(NameEdit { error: Some(error), ..edit }),
        }
        cx.notify();
    }

    /// 使っている数式があれば、数を見せて確かめる。
    fn ask_delete_name(&mut self, name: String, scope: Option<usize>, cx: &mut Context<Self>) {
        let users = self.workspace.doc().read_book(|book| book.count_name_users(&name, scope));
        match users {
            Some(0) => self.delete_name(&name, scope),
            Some(users) => self.notes.deleting = Some((name, scope, users)),
            None => self.workspace.set_error("保存中のため変更できません"),
        }
        cx.notify();
    }

    fn delete_name(&mut self, name: &str, scope: Option<usize>) {
        self.notes.deleting = None;
        if let Err(error) = self.workspace.change_book(|book| book.delete_name(name, scope)) {
            self.workspace.set_error(error);
        }
    }

    pub(crate) fn names_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let doc = self.workspace.doc();
        let names = doc.read_book(rust_crisp_sheet_core::Book::name_list).unwrap_or_default();
        let count = names.len();
        let hover = theme.ink(0.05);
        let rows: Vec<AnyElement> = names
            .into_iter()
            .take(PAGE)
            .enumerate()
            .map(|(index, name)| self.name_row(index, name, hover, cx))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(match &self.notes.name {
                Some(edit) => self.name_form(edit, cx),
                None => wide_button("name-add", "選んだ範囲に名前を付ける", &theme)
                    .on_click(cx.listener(|this, _, window, cx| this.start_name(None, window, cx)))
                    .into_any_element(),
            })
            .when(count == 0, |d| d.child(quiet("名前は、まだありません", theme.sub)))
            .children(rows)
            .when(count > PAGE, |d| {
                d.child(quiet(format!("ほかに {} 個あります", count - PAGE), theme.sub))
            })
            .into_any_element()
    }

    fn name_row(
        &self,
        index: usize,
        name: NameInfo,
        hover: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let key = (name.name.clone(), name.scope);
        let asking = self
            .notes
            .deleting
            .as_ref()
            .filter(|(name, scope, _)| (name, scope) == (&key.0, &key.1));
        let mut what = name.refers.clone();
        if let Some(sheet) = name.scope.and_then(|scope| self.sheet_name(scope)) {
            what = format!("{what}（{sheet} だけ）");
        }
        if !name.editable {
            what = format!("{what}（見るだけ）");
        }
        let (editable, area) = (name.editable, name.area);
        let (to_edit, to_delete) = (name.clone(), key);
        div()
            .id(("name-row", index))
            .role(Role::Button)
            .aria_label(format!("{} {what}", name.name))
            .mx(px(-6.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(8.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .when_some(area, |d, area| {
                d.cursor_pointer().hover(move |s| s.bg(hover)).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.show_area(area, window, cx);
                    },
                ))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_size(px(12.5)).child(name.name))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(theme.sub)
                                    .child(what),
                            ),
                    )
                    .when(editable, |d| {
                        d.child(
                            icon_button(
                                ("name-edit", index),
                                glyph::EDIT,
                                "名前を変える",
                                false,
                                &theme,
                            )
                            .size(px(26.))
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.start_name(Some(to_edit.clone()), window, cx);
                                },
                            )),
                        )
                        .child(
                            icon_button(
                                ("name-delete", index),
                                glyph::DELETE,
                                "名前を消す",
                                false,
                                &theme,
                            )
                            .size(px(26.))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let (name, scope) = to_delete.clone();
                                    this.ask_delete_name(name, scope, cx);
                                },
                            )),
                        )
                    }),
            )
            .when_some(asking.cloned(), |d, (name, scope, users)| {
                d.child(div().text_size(px(12.)).child(format!(
                    "{users} 個の数式が使っています。消すと、その数式は計算できなくなります。"
                )))
                .child(
                    choices(2)
                        .child(chip("name-keep", "やめる", false, &theme).on_click(cx.listener(
                            |this, _, _, cx| {
                                cx.stop_propagation();
                                this.notes.deleting = None;
                                cx.notify();
                            },
                        )))
                        .child(
                            chip("name-drop", "消す", false, &theme)
                                .text_color(theme.danger)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.delete_name(&name, scope);
                                    cx.notify();
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    fn name_form(&self, edit: &NameEdit, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let local = edit.local;
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pb(px(6.))
            .child(div().flex().child(input_box(&self.name_input, &theme, cx)))
            .child(div().flex().child(input_box(&self.refers_input, &theme, cx)))
            .when(edit.old.is_none(), |d| {
                let pick = |id, label, on: bool, value: bool, cx: &mut Context<Self>| {
                    chip(id, label, on, &theme).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(edit) = &mut this.notes.name {
                            edit.local = value;
                        }
                        cx.notify();
                    }))
                };
                d.child(
                    choices(2)
                        .child(pick("name-book", "ブック全体", !local, false, cx))
                        .child(pick("name-sheet", "このシートだけ", local, true, cx)),
                )
            })
            .when_some(edit.error.clone(), |d, error| {
                d.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon(glyph::WARNING, 12.))
                        .child(div().flex_1().min_w_0().child(error)),
                )
            })
            .child(
                choices(2)
                    .child(chip("name-cancel", "やめる", false, &theme).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.notes.name = None;
                            window.focus(&this.grid_focus, cx);
                            cx.notify();
                        },
                    )))
                    .child(
                        chip(
                            "name-set",
                            if edit.old.is_some() { "変える" } else { "付ける" },
                            true,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.commit_name(window, cx))),
                    ),
            )
            .into_any_element()
    }
}
