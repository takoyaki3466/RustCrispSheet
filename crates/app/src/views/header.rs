//! 上の帯（操作の検索、元に戻す、保存、窓の操作）と、表の上の数式バー。

use gpui::{Context, Div, MouseButton, Role, Window, WindowControlArea, div, prelude::*, px};

use crate::grid::state::EditOrigin;
use crate::theme::alpha;
use crate::views::{EDGE, HEADER, RAIL, Root};
use crate::widgets::{button, capsule, glyph, icon, icon_button, input_box};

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
        let (can_undo, can_redo) = self
            .workspace
            .doc()
            .read_book(|b| (b.undo_label().is_some(), b.redo_label().is_some()))
            .unwrap_or_default();
        let search_hover = theme.ink(0.05);

        div()
            .absolute()
            .top_0()
            .left(px(EDGE * 2. + RAIL))
            .right_0()
            .h(px(HEADER))
            .pt(px(EDGE))
            .pr(px(EDGE))
            .flex()
            .items_start()
            .gap(px(8.))
            .child(
                capsule(&theme).child(
                    div()
                        .id("open-palette")
                        .role(Role::Button)
                        .aria_label("操作を探す")
                        .relative()
                        .h_full()
                        .w(px(190.))
                        .px(px(14.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(search_hover))
                        .child(icon(glyph::SEARCH, 13.))
                        .child(div().flex_1().child("操作を探す"))
                        .child(div().text_size(px(11.5)).text_color(theme.sub).child("Ctrl+K"))
                        .on_click(cx.listener(|this, _, w, cx| this.open_command_palette(w, cx))),
                ),
            )
            .child(
                capsule(&theme)
                    .px(px(4.))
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
            .child(
                // 窓を動かす所。どのブックを見ているかも、ここでわかるようにする。
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(40.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.sub)
                            .child(self.book_title(self.workspace.active_doc)),
                    ),
            )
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
        let editing = self.workspace.editing.as_ref();
        let addr = editing.map_or_else(
            || self.workspace.selection_area().to_string(),
            |edit| edit.cell.to_string(),
        );
        let itself = self.own_reference;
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
                            let writing = this.workspace.writing;
                            match &mut this.workspace.editing {
                                Some(edit) if !writing => edit.origin = EditOrigin::FormulaBar,
                                Some(_) => {}
                                None => {
                                    let _ = this.workspace.start_edit(EditOrigin::FormulaBar);
                                }
                            }
                            cx.notify();
                        }),
                    )
                    .child(
                        input_box(&self.formula_input, &theme, cx)
                            .h(px(28.))
                            .bg(gpui::transparent_black()),
                    ),
            )
            .when(itself, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.warning)
                        .child("自分のセルを含みます"),
                )
            })
    }
}
