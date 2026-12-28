//! 上部の浮いた操作バー（リボンなし・少数の操作と Ctrl+K コマンド検索）と、表の上の数式バー。

use gpui::{
    ClickEvent, Context, Div, FontWeight, MouseButton, Role, Toggled, Window, WindowControlArea,
    div, prelude::*, px,
};
use table_editor_core::Axis;

use crate::grid::m4::SidePanel;
use crate::grid::state::{EditOrigin, WorkspaceState};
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
        let pill_btn = |id: &'static str, label: &'static str, tip_text: &'static str, on: bool| {
            let hover = theme.ink(0.07);
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(tip_text)
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .relative()
                .flex_none()
                .h(px(30.))
                .px(px(10.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .when(on, |d| d.bg(theme.ink(0.08)).text_color(theme.accent))
                .when(!on, |d| d.text_color(theme.text).hover(move |s| s.bg(hover)))
                .tooltip(tip(tip_text, theme))
                .child(label)
        };

        let restore = if window.is_maximized() { glyph::RESTORE } else { glyph::MAXIMIZE };
        let can_undo =
            self.workspace.doc().read_book(|b| b.undo_label().is_some()).unwrap_or(false);
        let can_redo =
            self.workspace.doc().read_book(|b| b.redo_label().is_some()).unwrap_or(false);
        let style = self.workspace.active_style();
        let filter_on = self.workspace.filter_status().has_filter;
        let panel = self.workspace.side_panel;
        // 幅が足りなければ、「操作を探す」から使えるものを先にしまう。窓を動かす所も残す。
        let width = window.viewport_size().width.as_f32();
        let (full, wide, roomy, filter) =
            (width >= 1340., width >= 1290., width >= 1060., width >= 900.);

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
            .gap(px(8.))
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
            .child(
                // リボンなし：少数のよく使う操作だけを1つのカプセルにまとめる。
                capsule(&theme)
                    .px(px(6.))
                    .gap(px(2.))
                    .children(roomy.then(|| {
                        pill_btn("fmt-bold", "B", "太字（Ctrl+B）", style.bold)
                            .font_weight(FontWeight::BOLD)
                            .on_click(cx.listener(|this, _, w, cx| {
                                if let Err(err) = this.workspace.toggle_bold() {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.sync_inputs(w, cx);
                                }
                                cx.notify();
                            }))
                    }))
                    .children(roomy.then(|| {
                        pill_btn("fmt-italic", "I", "斜体（Ctrl+I）", style.italic).on_click(
                            cx.listener(|this, _, w, cx| {
                                if let Err(err) = this.workspace.toggle_italic() {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.sync_inputs(w, cx);
                                }
                                cx.notify();
                            }),
                        )
                    }))
                    .children(roomy.then(|| {
                        pill_btn("fmt-under", "U", "下線（Ctrl+U）", style.underline).on_click(
                            cx.listener(|this, _, w, cx| {
                                if let Err(err) = this.workspace.toggle_underline() {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.sync_inputs(w, cx);
                                }
                                cx.notify();
                            }),
                        )
                    }))
                    .children(full.then(|| {
                        pill_btn("fmt-grid-border", "格子", "格子の罫線", false).on_click(
                            cx.listener(|this, _, w, cx| {
                                if let Err(err) = this
                                    .workspace
                                    .set_grid_borders(WorkspaceState::default_thin_border())
                                {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.sync_inputs(w, cx);
                                }
                                cx.notify();
                            }),
                        )
                    }))
                    .children(
                        roomy.then(|| div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(theme.ink(0.10))),
                    )
                    .child(
                        pill_btn(
                            "open-format",
                            "書式",
                            "セルの書式設定（Ctrl+1）",
                            panel == Some(SidePanel::Format),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_side_panel(SidePanel::Format, cx);
                        })),
                    )
                    .children(roomy.then(|| {
                        pill_btn(
                            "open-sort",
                            "並べ替え",
                            "並べ替えの設定",
                            panel == Some(SidePanel::Sort),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.workspace.side_panel == Some(SidePanel::Sort) {
                                this.workspace.side_panel = None;
                            } else if let Err(err) = this.workspace.open_sort_panel() {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }))
                    }))
                    .children(filter.then(|| {
                        pill_btn(
                            "toggle-filter",
                            "フィルター",
                            "フィルターのオン・オフ（Ctrl+Shift+L）",
                            filter_on,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Err(err) = this.workspace.toggle_filter() {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }))
                    }))
                    .children(wide.then(|| {
                        pill_btn(
                            "open-conditions",
                            "条件付き書式",
                            "値に合わせて色を付ける",
                            panel == Some(SidePanel::Conditions),
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.open_conditions(w, cx)))
                    }))
                    .children(wide.then(|| {
                        pill_btn(
                            "open-validation",
                            "入力規則",
                            "入力できる値を決める",
                            panel == Some(SidePanel::Validation),
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.open_validation(w, cx)))
                    }))
                    .children(wide.then(|| {
                        pill_btn(
                            "add-chart",
                            "グラフ",
                            "選んだ範囲からグラフを追加",
                            self.chart_menu.is_some() || panel == Some(SidePanel::Chart),
                        )
                        .on_click(cx.listener(
                            |this, event: &ClickEvent, _, cx| {
                                this.chart_menu = match this.chart_menu {
                                    Some(_) => None,
                                    None => Some(event.position()),
                                };
                                cx.notify();
                            },
                        ))
                    }))
                    .child(div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(theme.ink(0.10)))
                    .child(
                        icon_button(
                            "open-find",
                            glyph::SEARCH,
                            "検索（Ctrl+F）",
                            panel == Some(SidePanel::FindReplace),
                            &theme,
                        )
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.open_find_panel(false, w, cx);
                        })),
                    )
                    .child(
                        pill_btn(
                            "open-palette",
                            "操作を探す",
                            "コマンド検索（Ctrl+K）",
                            self.workspace.palette.open,
                        )
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.open_command_palette(w, cx);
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
                                let _ = this.workspace.start_edit(EditOrigin::FormulaBar);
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
