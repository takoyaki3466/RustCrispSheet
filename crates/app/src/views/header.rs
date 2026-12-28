//! 上部の浮いた操作バーと、表の上の数式バー。

use gpui::{Context, Div, MouseButton, Role, Window, WindowControlArea, div, prelude::*, px};
use table_editor_core::Axis;

use crate::grid::state::EditOrigin;
use crate::theme::alpha;
use crate::views::{EDGE, HEADER, Root, SIDEBAR};
use crate::widgets::{button, capsule, glyph, icon, icon_button, input_box, tip};

impl Root {
    pub(crate) fn header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let caption = |id: &'static str, glyph_ch, area, hover: gpui::Hsla| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(id)
                .window_control_area(area)
                .relative()
                .w(px(40.))
                .h_full()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .hover(move |style| style.bg(hover))
                .child(icon(glyph_ch, 10.))
        };
        let restore = if window.is_maximized() { glyph::RESTORE } else { glyph::MAXIMIZE };
        let can_undo =
            self.workspace.doc().read_book(|b| b.undo_label().is_some()).unwrap_or(false);
        let can_redo =
            self.workspace.doc().read_book(|b| b.redo_label().is_some()).unwrap_or(false);

        div()
            .absolute()
            .top_0()
            .left(px(EDGE * 2. + SIDEBAR))
            .right_0()
            .h(px(HEADER))
            .pt(px(EDGE))
            .pr(px(EDGE))
            .flex()
            .items_start()
            .gap(px(10.))
            .child(
                capsule(&theme)
                    .px(px(4.))
                    .child(
                        icon_button(
                            "act-new",
                            glyph::NEW_FILE,
                            "新規ブック（Ctrl+N）",
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Err(err) = this.workspace.new_book() {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(window, cx);
                                window.focus(&this.grid_focus, cx);
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_button("act-open", glyph::OPEN, "開く（Ctrl+O）", false, &theme)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_open_dialog(window, cx);
                            })),
                    )
                    .child(
                        icon_button(
                            "act-save-as",
                            glyph::SAVE_AS,
                            "名前を付けて保存（Ctrl+Shift+S）",
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let id = this.workspace.doc().id;
                            this.start_save_doc(id, true, window, cx);
                        })),
                    )
                    .child(div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(theme.ink(0.10)))
                    .child(
                        icon_button("act-undo", glyph::UNDO, "元に戻す（Ctrl+Z）", false, &theme)
                            .when(!can_undo, |d| d.opacity(0.35))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Err(err) = this.workspace.undo() {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.sync_inputs(window, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        icon_button("act-redo", glyph::REDO, "やり直す（Ctrl+Y）", false, &theme)
                            .when(!can_redo, |d| d.opacity(0.35))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Err(err) = this.workspace.redo() {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.sync_inputs(window, cx);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
            .child(button("main-save", "保存", true, &theme).h(px(40.)).rounded_full().on_click(
                cx.listener(|this, _, window, cx| {
                    let id = this.workspace.doc().id;
                    this.start_save_doc(id, false, window, cx);
                }),
            ))
            .child(
                capsule(&theme)
                    .child(caption(
                        "最小化",
                        glyph::MINIMIZE,
                        WindowControlArea::Min,
                        theme.ink(0.07),
                    ))
                    .child(caption("最大化", restore, WindowControlArea::Max, theme.ink(0.07)))
                    .child(caption(
                        "閉じる",
                        glyph::CLOSE,
                        WindowControlArea::Close,
                        alpha(theme.danger, 0.75),
                    )),
            )
    }

    pub(crate) fn formula_bar(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let addr = self.workspace.selection_area().to_string();
        let small_btn = |id: &'static str, label: &'static str, tip_text: &'static str| {
            let hover = theme.ink(0.06);
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(tip_text)
                .h(px(26.))
                .px(px(8.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(theme.sub)
                .cursor_pointer()
                .hover(move |s| s.bg(hover).text_color(theme.text))
                .tooltip(tip(tip_text, theme))
                .child(label)
        };

        div()
            .h(px(38.))
            .px(px(8.))
            .rounded(px(10.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .w(px(82.))
                    .flex_none()
                    .text_size(px(12.5))
                    .font_family("BIZ UDGothic")
                    .text_color(theme.sub)
                    .truncate()
                    .child(addr),
            )
            .child(div().w(px(1.)).h(px(18.)).bg(theme.line))
            .child(div().text_size(px(12.)).text_color(theme.sub).child("fx"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if !this.workspace.is_editing() {
                                this.workspace.start_edit(EditOrigin::FormulaBar);
                                cx.notify();
                            }
                        }),
                    )
                    .child(
                        input_box(&self.formula_input, &theme, cx)
                            .h(px(28.))
                            .bg(gpui::transparent_black()),
                    ),
            )
            .child(div().w(px(1.)).h(px(18.)).bg(theme.line))
            .child(small_btn("ins-row", "+行", "行を挿入").on_click(cx.listener(
                |this, _, w, cx| {
                    if let Err(err) = this.workspace.insert_lines(Axis::Rows) {
                        this.workspace.set_error(err.to_string());
                    } else {
                        this.sync_inputs(w, cx);
                    }
                    cx.notify();
                },
            )))
            .child(small_btn("del-row", "-行", "行を削除").on_click(cx.listener(
                |this, _, w, cx| {
                    if let Err(err) = this.workspace.delete_lines(Axis::Rows) {
                        this.workspace.set_error(err.to_string());
                    } else {
                        this.sync_inputs(w, cx);
                    }
                    cx.notify();
                },
            )))
            .child(small_btn("ins-col", "+列", "列を挿入").on_click(cx.listener(
                |this, _, w, cx| {
                    if let Err(err) = this.workspace.insert_lines(Axis::Columns) {
                        this.workspace.set_error(err.to_string());
                    } else {
                        this.sync_inputs(w, cx);
                    }
                    cx.notify();
                },
            )))
            .child(small_btn("del-col", "-列", "列を削除").on_click(cx.listener(
                |this, _, w, cx| {
                    if let Err(err) = this.workspace.delete_lines(Axis::Columns) {
                        this.workspace.set_error(err.to_string());
                    } else {
                        this.sync_inputs(w, cx);
                    }
                    cx.notify();
                },
            )))
    }
}
