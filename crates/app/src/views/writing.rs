//! 広い文章欄。選んだセルの中身を、表の上に広げた大きな欄で打つ。
//! 中身はセル内の編集と同じ入力欄なので、変換・確定・取り消しの扱いも同じ。

use gpui::{
    AnyElement, Context, Focusable, Modifiers, MouseButton, Role, Window, div, point, prelude::*,
    px,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::grid::state::EditOrigin;
use crate::views::Root;
use crate::widgets::button;

const LINE: f32 = 24.;

impl Root {
    pub(crate) fn open_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_modal() || self.is_any_editor_composing(cx) {
            return;
        }
        self.renaming_sheet = None;
        self.begin_in_cell_edit(window, cx);
        let Some(edit) = &mut self.workspace.editing else { return };
        edit.origin = EditOrigin::InCell;
        self.workspace.suggest = None;
        self.workspace.writing = true;
        self.writing_line = None;
        let focus = self.cell_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// 改行と、広い欄での確定のキー。受け取ったら `true`。変換中は呼ばれない。
    pub(crate) fn on_writing_key(
        &mut self,
        key: &str,
        held: Modifiers,
        in_cell: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let writing = self.workspace.writing && in_cell;
        match key {
            "enter" if writing && held.control => self.finish_writing(window, cx),
            "enter" if (held.alt && !held.control) || writing => {
                let input = if in_cell { &self.cell_input } else { &self.formula_input };
                input.update(cx, |input, cx| input.insert_newline(window, cx));
            }
            // 広い欄では、打っている途中で隣のセルへ移らない。
            "tab" if writing => {}
            _ => return false,
        }
        true
    }

    fn finish_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.commit_edit().is_ok() {
            self.finish_edit_and_focus_grid(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn writing_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let edit = self.workspace.editing.as_ref().filter(|_| self.workspace.writing)?;
        let theme = self.theme;
        let (cell, error) = (edit.cell, edit.error.clone());
        let letters = edit.text.graphemes(true).filter(|part| !part.contains('\n')).count();
        self.cell_input.update(cx, |input, _| input.set_colors(theme.sub, theme.accent));
        self.follow_caret(window, cx);
        let panel =
            div()
                .id("writing")
                .role(Role::Group)
                .aria_label("文章欄")
                .absolute()
                .top(px(16.))
                .bottom(px(16.))
                .left(px(16.))
                .right(px(16.))
                .p(px(16.))
                .rounded(px(14.))
                .bg(theme.card)
                .border_1()
                .border_color(theme.line)
                .shadow_lg()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(12.))
                        .text_color(theme.sub)
                        .child(cell.to_string())
                        .child(format!("{letters} 文字")),
                )
                .child(
                    div()
                        .id("writing-text")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.writing_scroll)
                        .text_size(px(15.))
                        .line_height(px(LINE))
                        .child(self.cell_input.clone()),
                )
                .children(error.map(|message| {
                    div().text_size(px(12.)).text_color(theme.danger).child(message)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.sub)
                                .child("Enter で改行、Ctrl+Enter で確定"),
                        )
                        .child(button("writing-cancel", "キャンセル", false, &theme).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.workspace.cancel_edit();
                                this.finish_edit_and_focus_grid(window, cx);
                            }),
                        ))
                        .child(button("writing-done", "確定", true, &theme).on_click(
                            cx.listener(|this, _, window, cx| this.finish_writing(window, cx)),
                        )),
                );
        Some(panel.into_any_element())
    }

    /// カーソルのある行が変わったら、見える所まで動かす。
    fn follow_caret(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(last) = self.writing_line else {
            // 開いた直後は欄の幅がまだ決まっていないので、描いた後にもう一度確かめる。
            self.writing_line = Some(usize::MAX);
            window.on_next_frame(|window, _| window.refresh());
            return;
        };
        let line = self.cell_input.read(cx).caret_line(window);
        if line == last {
            return;
        }
        self.writing_line = Some(line);
        let height = self.writing_scroll.bounds().size.height.as_f32();
        let offset = self.writing_scroll.offset();
        let (top, shown) = (line as f32 * LINE, -offset.y.as_f32());
        if height > LINE && (top < shown || top + LINE > shown + height) {
            let to = if top < shown { top } else { top + LINE - height };
            self.writing_scroll.set_offset(point(offset.x, px(-to)));
        }
    }
}
