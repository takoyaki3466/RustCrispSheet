//! 左側の浮いたガラスのサイドバー（ブック一覧・シート一覧・設定）。

use gpui::{
    AnimationExt as _, AnyElement, Context, Div, ElementId, Focusable, FontWeight, Role,
    SharedString, Stateful, div, prelude::*, px,
};

use crate::glass::surface;
use crate::theme::Theme;
use crate::views::{EDGE, NAME, ROW, Root, SIDEBAR};
use crate::widgets::{drawing, glyph, icon, icon_button, input_box, motion};

impl Root {
    pub(crate) fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let hover = theme.ink(0.05);
        let entry = |id: SharedString, aria: SharedString| {
            div()
                .id(id)
                .aria_label(aria)
                .relative()
                .h(px(ROW))
                .px(px(10.))
                .rounded(px(10.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
        };

        let books_list: Vec<_> = self
            .workspace
            .docs
            .iter()
            .enumerate()
            .map(|(idx, doc)| {
                let doc_id = doc.id;
                let active = idx == self.workspace.active_doc;
                let dirty = self.workspace.is_doc_dirty_by_id(doc_id);
                let title = if dirty { format!("{} *", doc.title) } else { doc.title.clone() };
                div()
                    .id(("book", doc_id as usize))
                    .role(Role::Tab)
                    .aria_label(title.clone())
                    .aria_selected(active)
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(theme.ink(0.08)))
                    .when(!active, |d| d.hover(move |s| s.bg(hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(target) = this.workspace.doc_index_by_id(doc_id) {
                            if let Err(err) = this.workspace.switch_book(target) {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(window, cx);
                                window.focus(&this.grid_focus, cx);
                            }
                        }
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(title))
                    .when(self.workspace.docs.len() > 1, |d| {
                        d.child(
                            mini_btn(
                                ("close-book", doc_id as usize),
                                glyph::CLOSE,
                                "ブックを閉じる",
                                20.,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.request_close_book(doc_id, window, cx);
                                },
                            )),
                        )
                    })
            })
            .collect();

        let doc = self.workspace.doc();
        let sheet_names: Vec<String> =
            doc.read_book(|b| b.sheet_names().map(str::to_owned).collect()).unwrap_or_default();
        let sheet_count = sheet_names.len();
        let active_sheet = doc.active_sheet;

        let sheet_entries: Vec<AnyElement> = sheet_names
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                let on = index == active_sheet;
                if self.renaming_sheet == Some(index) {
                    return div()
                        .id(("sheet-rename", index))
                        .h(px(ROW))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .child(input_box(&self.rename_input, &theme, cx).h(px(28.)))
                        .into_any_element();
                }
                entry(format!("sheet-{index}").into(), name.clone().into())
                    .role(Role::Tab)
                    .aria_selected(on)
                    .when(!on, |d| d.hover(move |s| s.bg(hover)))
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .when(on, |d| {
                        d.child(
                            mini_btn(
                                ("rename-sheet", index),
                                glyph::EDIT,
                                "シートの名前を変更",
                                18.,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    if this.workspace.is_editing()
                                        && this.workspace.commit_edit().is_err()
                                    {
                                        cx.notify();
                                        return;
                                    }
                                    this.renaming_sheet = Some(index);
                                    this.rename_input.update(cx, |i, cx| {
                                        i.set_text_silent(&name, false, window, cx);
                                    });
                                    let focus = this.rename_input.focus_handle(cx);
                                    window.focus(&focus, cx);
                                    cx.notify();
                                },
                            )),
                        )
                        .when(index > 0, |d| {
                            d.child(
                                mini_btn(
                                    ("move-up-sheet", index),
                                    glyph::UP,
                                    "シートを上へ移動",
                                    18.,
                                    false,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Err(err) =
                                            this.workspace.move_sheet(index, index - 1)
                                        {
                                            this.workspace.set_error(err.to_string());
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .when(index + 1 < sheet_count, |d| {
                            d.child(
                                mini_btn(
                                    ("move-down-sheet", index),
                                    glyph::DOWN,
                                    "シートを下へ移動",
                                    18.,
                                    false,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Err(err) =
                                            this.workspace.move_sheet(index, index + 1)
                                        {
                                            this.workspace.set_error(err.to_string());
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                        .when(sheet_count > 1, |d| {
                            d.child(
                                mini_btn(
                                    ("del-sheet", index),
                                    glyph::DELETE,
                                    "シートを削除",
                                    18.,
                                    true,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if let Err(err) = this.workspace.delete_sheet(index) {
                                            this.workspace.set_error(err.to_string());
                                        } else {
                                            this.sync_inputs(window, cx);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                        })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.renaming_sheet = None;
                        if let Err(err) = this.workspace.switch_sheet(index) {
                            this.workspace.set_error(err.to_string());
                        } else {
                            this.sync_inputs(window, cx);
                            window.focus(&this.grid_focus, cx);
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();

        let mark = div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(ROW))
            .rounded(px(10.))
            .bg(theme.ink(0.08))
            .with_spring(
                "mark",
                motion::spring(active_sheet as f32).with_epsilon(0.002),
                |d, at| d.top(px(at * (ROW + 2.))),
            );

        div()
            .absolute()
            .left(px(EDGE))
            .top(px(EDGE))
            .bottom(px(EDGE))
            .w(px(SIDEBAR))
            .rounded(px(18.))
            .child(surface(&theme, true, 18.))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .p(px(10.))
                    .child(
                        div()
                            .h(px(36.))
                            .px(px(10.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(NAME),
                            )
                            .child(
                                icon_button(
                                    "new-book-side",
                                    glyph::ADD,
                                    "新しいブック",
                                    false,
                                    &theme,
                                )
                                .size(px(28.))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if let Err(err) = this.workspace.new_book() {
                                            this.workspace.set_error(err.to_string());
                                        } else {
                                            this.sync_inputs(window, cx);
                                            window.focus(&this.grid_focus, cx);
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(4.))
                            .pb(px(8.))
                            .border_b_1()
                            .border_color(theme.line)
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(books_list),
                    )
                    .child(
                        div()
                            .id("sheets")
                            .flex_1()
                            .min_h_0()
                            .mt(px(8.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .relative()
                            .gap(px(2.))
                            .child(mark)
                            .children(sheet_entries),
                    )
                    .child(
                        entry("add-sheet".into(), "シートを追加".into())
                            .role(Role::Button)
                            .text_color(theme.sub)
                            .hover(move |s| s.bg(hover).text_color(theme.text))
                            .child(icon(glyph::ADD, 12.))
                            .child("シートを追加")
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
                    .child(
                        entry("settings".into(), "設定".into())
                            .role(Role::Button)
                            .hover(move |style| style.bg(hover))
                            .child(drawing(drawing::SETTINGS, 17., theme.sub))
                            .child("設定")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.options_open = true;
                                cx.notify();
                            })),
                    ),
            )
    }
}

fn mini_btn(
    id: impl Into<ElementId>,
    glyph_ch: &'static str,
    label: &'static str,
    size_px: f32,
    danger: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let hover = theme.ink(0.10);
    let hover_text = if danger { theme.danger } else { theme.text };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .size(px(size_px))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.sub)
        .hover(move |s| s.bg(hover).text_color(hover_text))
        .child(icon(glyph_ch, 9.))
}
