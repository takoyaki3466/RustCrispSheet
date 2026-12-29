//! 操作盤の中身（文字・数値の書式と、並べ替え）。

use std::sync::Arc;

use gpui::{AnyElement, Context, Div, FontWeight, Role, Stateful, Toggled, div, prelude::*, px};
use table_editor_core::ColumnKind;
use table_editor_core::address::column_name;
use table_editor_core::sort;
use table_editor_core::style::{Border, BorderKind, Color, Horizontal, StylePatch, Vertical};

use crate::grid::style_ui::{
    COLOR_SWATCHES, FONT_PRESETS, FONT_SIZE_PRESETS, NUMBER_FORMAT_PRESETS,
};
use crate::theme::{Theme, alpha};
use crate::views::Root;
use crate::views::rail::{stack, titled, wide_button};
use crate::widgets::{button, choices, glyph, icon_button, link, segment, segments, switch, tip};

const COLUMN_KINDS: [(&str, ColumnKind); 4] = [
    ("自動", ColumnKind::Auto),
    ("文字", ColumnKind::Text),
    ("数", ColumnKind::Number),
    ("日付", ColumnKind::Date),
];

pub(crate) fn section_title(label: &'static str, theme: &Theme) -> Div {
    div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.sub).child(label)
}

pub(crate) fn chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    on: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let label = label.into();
    let hover = theme.ink(0.08);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .h(px(28.))
        .min_w_0()
        .px(px(4.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .cursor_pointer()
        .when(on, |d| d.bg(alpha(theme.accent, 0.16)).text_color(theme.accent_text))
        .when(!on, |d| d.bg(theme.ink(0.05)).hover(move |s| s.bg(hover)))
        .child(div().min_w_0().truncate().child(label))
}

fn swatch_btn(
    id: impl Into<gpui::ElementId>,
    name: &'static str,
    color: Color,
    selected: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let fill_rgba = gpui::Rgba {
        r: f32::from(color.r) / 255.,
        g: f32::from(color.g) / 255.,
        b: f32::from(color.b) / 255.,
        a: 1.,
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(name)
        .h(px(22.))
        .rounded(px(6.))
        .bg(fill_rgba)
        .border_1()
        .border_color(if selected { theme.accent } else { theme.line })
        .cursor_pointer()
}

impl Root {
    pub(crate) fn font_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let style = self.workspace.active_style();
        stack("font-body")
            .child(
                choices(2)
                    .child(chip("p-bold", "太字", style.bold, &theme).on_click(cx.listener(
                        |this, _, w, cx| {
                            if let Err(err) = this.workspace.toggle_bold() {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(w, cx);
                            }
                            cx.notify();
                        },
                    )))
                    .child(chip("p-italic", "斜体", style.italic, &theme).on_click(cx.listener(
                        |this, _, w, cx| {
                            if let Err(err) = this.workspace.toggle_italic() {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(w, cx);
                            }
                            cx.notify();
                        },
                    )))
                    .child(chip("p-under", "下線", style.underline, &theme).on_click(cx.listener(
                        |this, _, w, cx| {
                            if let Err(err) = this.workspace.toggle_underline() {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(w, cx);
                            }
                            cx.notify();
                        },
                    )))
                    .child(chip("p-strike", "取り消し線", style.strikethrough, &theme).on_click(
                        cx.listener(|this, _, w, cx| {
                            if let Err(err) = this.workspace.toggle_strikethrough() {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(w, cx);
                            }
                            cx.notify();
                        }),
                    )),
            )
            // 書体
            .child(choices(2).children(FONT_PRESETS.iter().enumerate().map(|(i, &name)| {
                let active = style.font_name.eq_ignore_ascii_case(name);
                chip(("font", i), name, active, &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let patch =
                            StylePatch { font_name: Some(Arc::from(name)), ..Default::default() };
                        if let Err(err) = this.workspace.apply_style_patch(&patch) {
                            this.workspace.set_error(err.to_string());
                        }
                        cx.notify();
                    },
                ))
            })))
            // 文字サイズ
            .child(choices(4).children(FONT_SIZE_PRESETS.iter().enumerate().map(|(i, &pt)| {
                let active = (style.font_size - pt).abs() < 0.2;
                chip(("size", i), format!("{pt:.0}"), active, &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let patch = StylePatch { font_size: Some(pt), ..Default::default() };
                        if let Err(err) = this.workspace.apply_style_patch(&patch) {
                            this.workspace.set_error(err.to_string());
                        }
                        cx.notify();
                    },
                ))
            })))
            .into_any_element()
    }

    pub(crate) fn color_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let style = self.workspace.active_style();
        stack("color-body")
            .child(titled(
                "文字色",
                "txt-color-auto",
                "自動に戻す",
                &theme,
                cx.listener(|this, _, _, cx| {
                    let patch = StylePatch { text_color: Some(None), ..Default::default() };
                    if let Err(err) = this.workspace.apply_style_patch(&patch) {
                        this.workspace.set_error(err.to_string());
                    }
                    cx.notify();
                }),
            ))
            .child(choices(7).children(COLOR_SWATCHES.iter().enumerate().map(
                |(i, &(name, color))| {
                    swatch_btn(("tc", i), name, color, style.text_color == Some(color), &theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let patch =
                                StylePatch { text_color: Some(Some(color)), ..Default::default() };
                            if let Err(err) = this.workspace.apply_style_patch(&patch) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }))
                },
            )))
            .child(titled(
                "塗りつぶし",
                "fill-clear",
                "塗りなし",
                &theme,
                cx.listener(|this, _, _, cx| {
                    let patch = StylePatch { fill: Some(None), ..Default::default() };
                    if let Err(err) = this.workspace.apply_style_patch(&patch) {
                        this.workspace.set_error(err.to_string());
                    }
                    cx.notify();
                }),
            ))
            .child(choices(7).children(COLOR_SWATCHES.iter().enumerate().map(
                |(i, &(name, color))| {
                    swatch_btn(("fc", i), name, color, style.fill == Some(color), &theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            let patch =
                                StylePatch { fill: Some(Some(color)), ..Default::default() };
                            if let Err(err) = this.workspace.apply_style_patch(&patch) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }),
                    )
                },
            )))
            .into_any_element()
    }

    pub(crate) fn align_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let style = self.workspace.active_style();
        let horiz_opts = [
            ("標準", Horizontal::General),
            ("左", Horizontal::Left),
            ("中央", Horizontal::Center),
            ("右", Horizontal::Right),
        ];
        let horiz_idx = horiz_opts.iter().position(|(_, h)| *h == style.horizontal);

        let vert_opts =
            [("上", Vertical::Top), ("中央", Vertical::Center), ("下", Vertical::Bottom)];
        let vert_idx = vert_opts.iter().position(|(_, v)| *v == style.vertical);
        stack("align-body")
            .child(segments(
                "align-h",
                &theme,
                horiz_idx,
                horiz_opts.into_iter().enumerate().map(|(i, (label, h))| {
                    segment(("ah", i), label, style.horizontal == h, &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let patch = StylePatch { horizontal: Some(h), ..Default::default() };
                            if let Err(err) = this.workspace.apply_style_patch(&patch) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        },
                    ))
                }),
            ))
            .child(segments(
                "align-v",
                &theme,
                vert_idx,
                vert_opts.into_iter().enumerate().map(|(i, (label, v))| {
                    segment(("av", i), label, style.vertical == v, &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let patch = StylePatch { vertical: Some(v), ..Default::default() };
                            if let Err(err) = this.workspace.apply_style_patch(&patch) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        },
                    ))
                }),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(12.5)).child("折り返して全体を表示"))
                    .child(switch("wrap-sw", "折り返し", style.wrap, &theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Err(err) = this.workspace.toggle_wrap() {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(12.5)).child(format!("字下げ（{}）", style.indent)))
                    .child(
                        choices(2)
                            .w(px(124.))
                            .child(chip("indent-dec", "減らす", false, &theme).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Err(err) = this.workspace.adjust_indent(-1) {
                                        this.workspace.set_error(err.to_string());
                                    }
                                    cx.notify();
                                }),
                            ))
                            .child(chip("indent-inc", "増やす", false, &theme).on_click(
                                cx.listener(|this, _, _, cx| {
                                    if let Err(err) = this.workspace.adjust_indent(1) {
                                        this.workspace.set_error(err.to_string());
                                    }
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(
                wide_button("open-writing", "広い文章欄で書く", &theme)
                    .on_click(cx.listener(|this, _, window, cx| this.open_writing(window, cx))),
            )
            .into_any_element()
    }

    pub(crate) fn border_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let border_kinds = [
            ("細線", BorderKind::Thin),
            ("中線", BorderKind::Medium),
            ("太線", BorderKind::Thick),
            ("破線", BorderKind::Dashed),
            ("点線", BorderKind::Dotted),
            ("二重", BorderKind::Double),
        ];
        let cur_border = self.border_kind;
        stack("border-body")
            .child(choices(3).children(border_kinds.into_iter().enumerate().map(
                |(i, (label, kind))| {
                    chip(("bk", i), label, cur_border == kind, &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.border_kind = kind;
                            cx.notify();
                        },
                    ))
                },
            )))
            .child(
                choices(3)
                    .child(button("b-grid", "格子", false, &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            let border = Border::new(this.border_kind, None);
                            if let Err(err) = this.workspace.set_grid_borders(border) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        },
                    )))
                    .child(button("b-outer", "外枠", false, &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            let border = Border::new(this.border_kind, None);
                            if let Err(err) = this.workspace.set_outer_border(border) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        },
                    )))
                    .child(button("b-none", "消す", false, &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Err(err) = this.workspace.clear_borders() {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        },
                    ))),
            )
            .into_any_element()
    }

    pub(crate) fn merge_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let style = self.workspace.active_style();
        let has_merge = self
            .workspace
            .doc()
            .read_book(|b| {
                !b.merges(self.workspace.doc().active_sheet)
                    .intersecting(self.workspace.selection_area())
                    .is_empty()
            })
            .unwrap_or(false);
        let single_cell = {
            let a = self.workspace.selection_area();
            a.first == a.last
        };
        stack("merge-body")
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        wide_button("p-center-across", "選択範囲内で中央にする", &theme)
                            .tooltip(tip(
                                "セルを分けたまま中央に置くので、並べ替えができます",
                                theme,
                            ))
                            .when(style.horizontal == Horizontal::CenterAcross, |d| {
                                d.text_color(theme.accent_text)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Err(err) = this.workspace.set_center_across() {
                                    this.workspace.set_error(err.to_string());
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        choices(2)
                            .child(
                                button("p-merge", "セルを結合", false, &theme)
                                    .when(single_cell, |d| d.opacity(0.4))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Err(msg) = this.workspace.request_merge() {
                                            this.workspace.set_error(msg);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                button("p-unmerge", "結合を解除", false, &theme)
                                    .when(!has_merge, |d| d.opacity(0.4))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Err(err) = this.workspace.unmerge_selection() {
                                            this.workspace.set_error(err.to_string());
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn number_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let cur_fmt = self.workspace.active_format();
        stack("number-body")
            .child(choices(2).children(NUMBER_FORMAT_PRESETS.iter().enumerate().map(
                |(i, preset)| {
                    let active = cur_fmt.as_deref() == preset.format;
                    chip(("nf", i), preset.label, active, &theme).on_click(cx.listener(
                        move |this, _, w, cx| {
                            if let Err(err) = this.workspace.set_number_format(preset.format) {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(w, cx);
                            }
                            cx.notify();
                        },
                    ))
                },
            )))
            .into_any_element()
    }

    pub(crate) fn kind_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        stack("kind-body")
            .child(choices(4).children(COLUMN_KINDS.into_iter().enumerate().map(
                |(i, (label, kind))| {
                    let on = self.workspace.active_column_kind() == kind;
                    chip(("kind", i), label, on, &theme)
                        .when(kind == ColumnKind::Auto, |d| {
                            d.tooltip(tip("日付に見えるものや先頭の0は、文字のまま残します", theme))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(err) = this.workspace.set_column_kind(kind) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }))
                },
            )))
            .into_any_element()
    }

    pub(crate) fn sort_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let Some(state) = &self.workspace.sort_panel else {
            return stack("sort-panel").into_any_element();
        };
        let area_text = state.area.to_string();
        let has_header = state.has_header;
        let case_sensitive = state.case_sensitive;
        let has_merges = !state.blocking_merges.is_empty();
        let merge_count = state.blocking_merges.len();
        let key_count = state.keys.len();

        let key_rows: Vec<_> = state
            .keys
            .iter()
            .enumerate()
            .map(|(idx, key)| {
                let col_label = format!("{} 列", column_name(key.column));
                let order_label = match key.order {
                    sort::Order::Ascending => "昇順",
                    sort::Order::Descending => "降順",
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .p(px(6.))
                    .rounded(px(9.))
                    .bg(theme.ink(0.03))
                    .child(
                        icon_button(("sc-prev", idx), glyph::LEFT, "前の列", false, &theme)
                            .size(px(26.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = &mut this.workspace.sort_panel {
                                    p.cycle_column(idx, -1);
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().text_size(px(13.)).child(col_label))
                    .child(
                        icon_button(("sc-next", idx), glyph::RIGHT, "次の列", false, &theme)
                            .size(px(26.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = &mut this.workspace.sort_panel {
                                    p.cycle_column(idx, 1);
                                }
                                cx.notify();
                            })),
                    )
                    .child(chip(("sc-ord", idx), order_label, true, &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(p) = &mut this.workspace.sort_panel {
                                p.toggle_order(idx);
                            }
                            cx.notify();
                        },
                    )))
                    .when(key_count > 1, |d| {
                        d.child(
                            icon_button(
                                ("sc-del", idx),
                                glyph::DELETE,
                                "基準を削除",
                                false,
                                &theme,
                            )
                            .size(px(26.))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if let Some(p) = &mut this.workspace.sort_panel {
                                        p.remove_key(idx);
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                    })
            })
            .collect();

        let panel = stack("sort-panel")
            .child(div().text_size(px(12.)).text_color(theme.sub).child(format!("対象範囲  {area_text}")))
            // P8：結合セルがあるときの事前通知と解除提案
            .when(has_merges, |d| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(10.))
                        .bg(alpha(theme.warning, 0.12))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.text)
                                .child(format!(
                                    "範囲に結合セルが {merge_count} 件含まれているため、このままでは並べ替えできません。"
                                )),
                        )
                        .child(
                            button("sort-unmerge-run", "結合を解除して並べ替える", false, &theme)
                                .on_click(cx.listener(|this, _, w, cx| {
                                    if let Err(err) = this.workspace.unmerge_and_execute_sort() {
                                        this.workspace.set_error(err.to_string());
                                    } else {
                                        this.sync_inputs(w, cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(13.)).child("先頭行を見出しとして扱う"))
                    .child(switch("sort-header", "先頭行を見出しとして扱う", has_header, &theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(p) = &mut this.workspace.sort_panel {
                                p.has_header = !p.has_header;
                            }
                            cx.notify();
                        }))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(13.)).child("大文字と小文字を区別する"))
                    .child(
                        switch("sort-case", "大文字と小文字を区別する", case_sensitive, &theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(p) = &mut this.workspace.sort_panel {
                                    p.case_sensitive = !p.case_sensitive;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(section_title("基準にする列", &theme))
            .child(div().flex().flex_col().gap(px(6.)).children(key_rows))
            .child(link("sort-add-key", "基準の列を追加", &theme).text_size(px(12.5)).on_click(
                cx.listener(|this, _, _, cx| {
                    if let Some(p) = &mut this.workspace.sort_panel {
                        p.add_key();
                    }
                    cx.notify();
                }),
            ))
            .child(
                div().flex().justify_end().gap(px(8.)).child(
                    button("sort-run", "並べ替える", false, &theme)
                        .when(has_merges, |d| d.opacity(0.4))
                        .on_click(cx.listener(|this, _, w, cx| {
                            if let Err(err) = this.workspace.execute_sort() {
                                this.workspace.set_error(err.to_string());
                            } else {
                                this.sync_inputs(w, cx);
                            }
                            cx.notify();
                        })),
                ),
            );

        panel.into_any_element()
    }
}
