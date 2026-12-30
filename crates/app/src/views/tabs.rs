//! 表の下端の、シートの一覧（N10）。

use gpui::{
    AnimationExt as _, AnyElement, ClickEvent, Context, Div, Focusable, MouseButton,
    MouseDownEvent, Role, Window, div, prelude::*, px,
};

use crate::views::{EDGE, Root};
use crate::widgets::{glyph, icon, icon_button, input_box, motion};

const MENU: f32 = 150.;

impl Root {
    pub(crate) fn sheet_tabs(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let hover = theme.ink(0.05);
        let doc = self.workspace.doc();
        // 裏の処理でブックを読めない間も、画面が覚えている名前を出し続ける。
        let names: Vec<String> = doc
            .read_book(|b| b.sheet_names().map(str::to_owned).collect())
            .unwrap_or_else(|| self.known_sheets.borrow().clone());
        if *self.known_sheets.borrow() != names {
            self.known_sheets.borrow_mut().clone_from(&names);
        }
        let active = doc.active_sheet;
        let tabs = names.into_iter().enumerate().map(|(index, name)| {
            let on = index == active;
            if self.renaming_sheet == Some(index) {
                return div()
                    .id(("sheet-rename", index))
                    .flex_none()
                    .w(px(150.))
                    .child(input_box(&self.rename_input, &theme, cx).h(px(28.)))
                    .into_any_element();
            }
            div()
                .id(("sheet", index))
                .role(Role::Tab)
                .aria_label(name.clone())
                .aria_selected(on)
                .flex_none()
                .h(px(28.))
                .max_w(px(200.))
                .px(px(12.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme.ink(0.08)))
                .when(!on, |d| d.text_color(theme.sub).hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.start_rename_sheet(index, window, cx);
                    } else {
                        this.show_sheet(index, window, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        this.show_sheet(index, window, cx);
                        // 先に一覧を合わせないと、次に描くときにメニューが閉じる。
                        this.follow_sheet();
                        if this.workspace.doc().active_sheet == index {
                            this.sheet_menu = Some((index, event.position));
                        }
                    }),
                )
                .child(div().min_w_0().truncate().child(name))
                .when(on, |d| {
                    d.child(
                        icon_button(
                            ("sheet-menu", index),
                            glyph::DOWN,
                            "シートの操作",
                            false,
                            &theme,
                        )
                        .size(px(20.))
                        .mr(px(-6.))
                        .on_click(cx.listener(
                            move |this, event: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.sheet_menu = Some((index, event.position()));
                                cx.notify();
                            },
                        )),
                    )
                })
                .into_any_element()
        });
        let tabs: Vec<_> = tabs.collect();
        div()
            .h(px(30.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .id("sheets")
                    .role(Role::TabList)
                    .aria_label("シート")
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .flex()
                    .gap(px(2.))
                    .children(tabs),
            )
            .child(
                icon_button("add-sheet", glyph::ADD, "シートを追加", false, &theme)
                    .size(px(28.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Err(err) = this.workspace.add_sheet() {
                            this.workspace.set_error(err.to_string());
                        } else {
                            this.sync_inputs(window, cx);
                            window.focus(&this.grid_focus, cx);
                        }
                        cx.notify();
                    })),
            )
    }

    pub(crate) fn show_sheet(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming_sheet = None;
        if self.workspace.is_editing() && self.workspace.doc().active_sheet == index {
            // 今のシートを押しただけなら、打っている内容に触れない。
        } else if self.peek_sheet(index, window, cx) {
            // 数式を打っている途中なら、参照を選べるように編集を続ける。
        } else if let Err(err) = self.workspace.switch_sheet(index) {
            self.workspace.set_error(err.to_string());
        } else {
            self.sync_inputs(window, cx);
            window.focus(&self.grid_focus, cx);
        }
        cx.notify();
    }

    fn start_rename_sheet(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.is_editing() && self.workspace.commit_edit().is_err() {
            cx.notify();
            return;
        }
        let name =
            self.workspace.doc().read_book(|b| b.sheet_names().nth(index).map(str::to_owned));
        let Some(name) = name.flatten() else { return };
        self.renaming_sheet = Some(index);
        self.rename_input.update(cx, |input, cx| {
            input.set_text_silent(&name, false, window, cx);
            input.select_whole(window, cx);
        });
        let focus = self.rename_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// 選んだシートの見出しが見えるように、一覧を動かす。
    pub(crate) fn follow_sheet(&mut self) {
        let doc = self.workspace.doc();
        let at = (doc.id, doc.active_sheet);
        if self.shown_sheet != at {
            self.shown_sheet = at;
            self.sheet_menu = None;
            self.renaming_sheet = None;
            self.tab_scroll.scroll_to_item(at.1);
        }
    }

    pub(crate) fn sheet_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (index, at) = self.sheet_menu?;
        let theme = self.theme;
        let count = self.workspace.doc().sheets.len();
        let size = window.viewport_size();
        let left = at.x.as_f32().min(size.width.as_f32() - MENU - EDGE).max(EDGE);
        let item = |id: &'static str, glyph, label: &'static str, danger: bool| {
            let hover = theme.ink(0.05);
            div()
                .id(id)
                .role(Role::MenuItem)
                .aria_label(label)
                .h(px(32.))
                .px(px(10.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .when(danger, |d| d.text_color(theme.danger))
                .child(icon(glyph, 12.))
                .child(label)
        };
        let move_to = |to: usize| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.sheet_menu = None;
                if let Err(err) = this.workspace.move_sheet(index, to) {
                    this.workspace.set_error(err.to_string());
                }
                cx.notify();
            })
        };
        let menu = div()
            .id("sheet-menu")
            .role(Role::Menu)
            .aria_label("シートの操作")
            .absolute()
            .left(px(left))
            .bottom(px(size.height.as_f32() - at.y.as_f32() + 14.))
            .w(px(MENU))
            .p(px(5.))
            .rounded(px(12.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.sheet_menu = None;
                cx.notify();
            }))
            .child(item("sheet-name", glyph::EDIT, "名前を変更", false).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.sheet_menu = None;
                    this.start_rename_sheet(index, window, cx);
                },
            )))
            .children((index > 0).then(|| {
                item("sheet-left", glyph::LEFT, "左へ移動", false).on_click(move_to(index - 1))
            }))
            .children((index + 1 < count).then(|| {
                item("sheet-right", glyph::RIGHT, "右へ移動", false).on_click(move_to(index + 1))
            }))
            .children((count > 1).then(|| {
                item("sheet-delete", glyph::DELETE, "削除", true).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.sheet_menu = None;
                        if let Err(err) = this.workspace.delete_sheet(index) {
                            this.workspace.set_error(err.to_string());
                        } else {
                            this.sync_inputs(window, cx);
                        }
                        cx.notify();
                    },
                ))
            }))
            .with_animation("sheet-menu-in", motion::ease(200), |d, part| d.opacity(part));
        Some(menu.into_any_element())
    }
}
