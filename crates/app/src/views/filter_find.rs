//! 右側に重なるポップアップ（フィルター・検索と置換）。表は見えたままにする。

use gpui::{AnyElement, ClickEvent, Context, Role, Toggled, div, prelude::*, px};
use table_editor_core::address::column_name;
use table_editor_core::{filter, find};

use crate::grid::m4::{FilterCondKind, FilterTab, FindScopeKind};
use crate::theme::{Theme, alpha};
use crate::views::Root;
use crate::views::panels::{popup_overlay, section_title, side_popup_shell};
use crate::widgets::{button, glyph, icon, input_box, link, segment, segments, switch};

fn opt_chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    on: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    let hover = theme.ink(0.08);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .h(px(28.))
        .px(px(10.))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .cursor_pointer()
        .when(on, |d| d.bg(alpha(theme.accent, 0.16)).text_color(theme.accent))
        .when(!on, |d| d.bg(theme.ink(0.05)).hover(move |s| s.bg(hover)))
        .child(label)
}

impl Root {
    pub(crate) fn filter_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.workspace.filter_panel.as_ref()?;
        let theme = self.theme;
        let col = state.column;
        let title = format!("{} 列のフィルター", column_name(col));
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.workspace.side_panel = None;
            this.workspace.filter_panel = None;
            cx.notify();
        });

        let tab_idx = match state.tab {
            FilterTab::Values => 0,
            FilterTab::Condition => 1,
        };
        let tabs = segments(
            "filter-tab",
            &theme,
            Some(tab_idx),
            [
                segment("ft-vals", "値の一覧", state.tab == FilterTab::Values, &theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(p) = &mut this.workspace.filter_panel {
                            p.tab = FilterTab::Values;
                            p.error = None;
                        }
                        cx.notify();
                    }),
                ),
                segment("ft-cond", "条件", state.tab == FilterTab::Condition, &theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(p) = &mut this.workspace.filter_panel {
                            p.tab = FilterTab::Condition;
                            p.error = None;
                        }
                        cx.notify();
                    }),
                ),
            ],
        );

        let mut panel = side_popup_shell("filter-panel", title, &theme, close).child(tabs);

        match state.tab {
            FilterTab::Values => {
                let all_checked = state.all_visible_selected();
                let visible = state.visible_values();
                let limit = 200usize;
                let truncated = visible.len() > limit;
                let rows: Vec<_> = visible
                    .into_iter()
                    .take(limit)
                    .enumerate()
                    .map(|(i, item)| {
                        let raw_text = item.text.clone();
                        let label = if item.text.is_empty() {
                            "(空白)".to_owned()
                        } else {
                            item.text.clone()
                        };
                        let checked = state.selected.contains(&item.text);
                        let hover = theme.ink(0.05);
                        div()
                            .id(("fv", i))
                            .role(Role::Button)
                            .aria_label(label.clone())
                            .h(px(28.))
                            .px(px(8.))
                            .rounded(px(7.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = &mut this.workspace.filter_panel {
                                    p.toggle_value(&raw_text);
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .size(px(16.))
                                    .rounded(px(4.))
                                    .bg(if checked { theme.accent.into() } else { theme.ink(0.08) })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |d| {
                                        d.child(icon(glyph::CHECK, 10.).text_color(gpui::white()))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.sub)
                                    .child(format!("{}", item.count)),
                            )
                    })
                    .collect();

                panel = panel
                    .child(input_box(&self.filter_search_input, &theme, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                link(
                                    "f-toggle-all",
                                    if all_checked { "すべて解除" } else { "すべて選択" },
                                    &theme,
                                )
                                .text_size(px(12.))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        if let Some(p) = &mut this.workspace.filter_panel {
                                            p.toggle_select_all_visible();
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.sub)
                                    .child(format!("{} 件選択中", state.selected.len())),
                            ),
                    )
                    .child(
                        div()
                            .id("filter-values-list")
                            .max_h(px(240.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(rows)
                            .when(truncated, |d| {
                                d.child(
                                    div()
                                        .p(px(6.))
                                        .text_size(px(11.5))
                                        .text_color(theme.sub)
                                        .child(
                                            "先頭 200 件を表示しています。上の欄で絞り込めます。",
                                        ),
                                )
                            }),
                    );
            }
            FilterTab::Condition => {
                let kinds = [
                    ("条件なし", FilterCondKind::None),
                    ("空のセル", FilterCondKind::Blank),
                    ("空以外", FilterCondKind::NotBlank),
                    ("数値の条件", FilterCondKind::Number),
                    ("文字の条件", FilterCondKind::Text),
                    ("上位・下位", FilterCondKind::TopBottom),
                ];
                panel = panel.child(div().flex().flex_wrap().gap(px(4.)).children(
                    kinds.into_iter().enumerate().map(|(i, (label, kind))| {
                        opt_chip(("fk", i), label, state.cond_kind == kind, &theme).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(p) = &mut this.workspace.filter_panel {
                                    p.cond_kind = kind;
                                    p.error = None;
                                }
                                cx.notify();
                            }),
                        )
                    }),
                ));

                match state.cond_kind {
                    FilterCondKind::Number => {
                        let ops = [
                            ("等しい", filter::NumberOp::Equal),
                            ("等しくない", filter::NumberOp::NotEqual),
                            ("より大きい", filter::NumberOp::Greater),
                            ("以上", filter::NumberOp::GreaterOrEqual),
                            ("より小さい", filter::NumberOp::Less),
                            ("以下", filter::NumberOp::LessOrEqual),
                        ];
                        panel = panel
                            .child(div().flex().flex_wrap().gap(px(4.)).children(
                                ops.into_iter().enumerate().map(|(i, (label, op))| {
                                    opt_chip(("fno1", i), label, state.num_op == op, &theme)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(p) = &mut this.workspace.filter_panel {
                                                p.num_op = op;
                                            }
                                            cx.notify();
                                        }))
                                }),
                            ))
                            .child(input_box(&self.filter_val1_input, &theme, cx))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(div().text_size(px(12.5)).child("2つ目の条件を足す"))
                                    .child(
                                        switch(
                                            "fn-second",
                                            "2つ目の条件",
                                            state.num_second,
                                            &theme,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(p) = &mut this.workspace.filter_panel {
                                                    p.num_second = !p.num_second;
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            )
                            .when(state.num_second, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .gap(px(6.))
                                        .child(
                                            opt_chip(
                                                "fn-and",
                                                "かつ（AND）",
                                                state.num_join == filter::Join::And,
                                                &theme,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    if let Some(p) =
                                                        &mut this.workspace.filter_panel
                                                    {
                                                        p.num_join = filter::Join::And;
                                                    }
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                        .child(
                                            opt_chip(
                                                "fn-or",
                                                "または（OR）",
                                                state.num_join == filter::Join::Or,
                                                &theme,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    if let Some(p) =
                                                        &mut this.workspace.filter_panel
                                                    {
                                                        p.num_join = filter::Join::Or;
                                                    }
                                                    cx.notify();
                                                }),
                                            ),
                                        ),
                                )
                                .child(div().flex().flex_wrap().gap(px(4.)).children(
                                    ops.into_iter().enumerate().map(|(i, (label, op))| {
                                        opt_chip(("fno2", i), label, state.num_op2 == op, &theme)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(p) = &mut this.workspace.filter_panel {
                                                    p.num_op2 = op;
                                                }
                                                cx.notify();
                                            }))
                                    }),
                                ))
                                .child(input_box(
                                    &self.filter_val2_input,
                                    &theme,
                                    cx,
                                ))
                            });
                    }
                    FilterCondKind::Text => {
                        let ops = [
                            ("含む", filter::TextOp::Contains),
                            ("含まない", filter::TextOp::NotContains),
                            ("で始まる", filter::TextOp::StartsWith),
                            ("で終わる", filter::TextOp::EndsWith),
                            ("一致", filter::TextOp::Equal),
                            ("一致しない", filter::TextOp::NotEqual),
                        ];
                        panel = panel
                            .child(div().flex().flex_wrap().gap(px(4.)).children(
                                ops.into_iter().enumerate().map(|(i, (label, op))| {
                                    opt_chip(("fto", i), label, state.text_op == op, &theme)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(p) = &mut this.workspace.filter_panel {
                                                p.text_op = op;
                                            }
                                            cx.notify();
                                        }))
                                }),
                            ))
                            .child(input_box(&self.filter_val1_input, &theme, cx));
                    }
                    FilterCondKind::TopBottom => {
                        panel = panel
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .child(
                                        opt_chip("ftb-top", "上位", state.top_is_top, &theme)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(p) = &mut this.workspace.filter_panel {
                                                    p.top_is_top = true;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        opt_chip("ftb-bot", "下位", !state.top_is_top, &theme)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(p) = &mut this.workspace.filter_panel {
                                                    p.top_is_top = false;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        opt_chip("ftb-cnt", "件", !state.top_percent, &theme)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(p) = &mut this.workspace.filter_panel {
                                                    p.top_percent = false;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        opt_chip("ftb-pct", "%", state.top_percent, &theme)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(p) = &mut this.workspace.filter_panel {
                                                    p.top_percent = true;
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(input_box(&self.filter_val1_input, &theme, cx));
                    }
                    _ => {}
                }
            }
        }

        if let Some(err) = &state.error {
            panel =
                panel.child(div().text_size(px(12.)).text_color(theme.danger).child(err.clone()));
        }

        panel = panel.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    link("filter-clear-col", "この列を解除", &theme).text_size(px(12.)).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Err(err) = this.workspace.clear_filter_column(col) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(button("filter-clear-all", "すべて解除", false, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Err(err) = this.workspace.clear_filter() {
                                    this.workspace.set_error(err.to_string());
                                }
                                cx.notify();
                            }),
                        ))
                        .child(button("filter-apply", "条件を適用", false, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Err(msg) = this.workspace.apply_filter_panel() {
                                    this.workspace.set_error(msg);
                                }
                                cx.notify();
                            }),
                        )),
                ),
        );

        Some(popup_overlay(panel))
    }

    pub(crate) fn find_replace_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let fr = &self.workspace.find_replace;
        let replace_mode = fr.replace_mode;
        let count_label = fr.count_label();
        let status = fr.status.clone();
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.workspace.side_panel = None;
            cx.notify();
        });

        let mode_tabs = segments(
            "fr-mode",
            &theme,
            Some(usize::from(replace_mode)),
            [
                segment("fr-find", "検索", !replace_mode, &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.workspace.find_replace.replace_mode = false;
                        cx.notify();
                    },
                )),
                segment("fr-replace", "置換", replace_mode, &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.workspace.find_replace.replace_mode = true;
                        cx.notify();
                    },
                )),
            ],
        );

        let scopes = [
            ("選択範囲", FindScopeKind::Area),
            ("シート", FindScopeKind::Sheet),
            ("ブック全体", FindScopeKind::Book),
        ];
        let scope_idx = scopes.iter().position(|(_, s)| *s == fr.scope);

        let look_ins = [("表示文字", find::LookIn::Display), ("数式", find::LookIn::Formulas)];
        let look_idx = look_ins.iter().position(|(_, l)| *l == fr.options.look_in);

        let panel = side_popup_shell(
            "find-replace-panel",
            if replace_mode { "検索と置換" } else { "検索" },
            &theme,
            close,
        )
        .child(mode_tabs)
        .child(input_box(&self.find_input, &theme, cx))
        .when(replace_mode, |d| d.child(input_box(&self.replace_input, &theme, cx)))
        .when(!count_label.is_empty(), |d| {
            d.child(div().text_size(px(12.)).text_color(theme.sub).child(count_label))
        })
        .when_some(status, |d, msg| {
            d.child(div().text_size(px(12.)).text_color(theme.accent).child(msg))
        })
        .child(section_title("範囲", &theme))
        .child(segments(
            "fr-scope",
            &theme,
            scope_idx,
            scopes.into_iter().enumerate().map(|(i, (label, scope))| {
                segment(("frs", i), label, fr.scope == scope, &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.workspace.find_replace.scope = scope;
                        if scope == FindScopeKind::Area {
                            this.workspace.find_replace.fixed_area =
                                Some(this.workspace.selection_area());
                        }
                        this.workspace.refresh_find();
                        cx.notify();
                    },
                ))
            }),
        ))
        .child(segments(
            "fr-look",
            &theme,
            look_idx,
            look_ins.into_iter().enumerate().map(|(i, (label, look))| {
                segment(("frl", i), label, fr.options.look_in == look, &theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.workspace.find_replace.options.look_in = look;
                        this.workspace.refresh_find();
                        cx.notify();
                    }),
                )
            }),
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    opt_chip("fr-case", "大文字・小文字を区別", fr.options.case_sensitive, &theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace.find_replace.options.case_sensitive =
                                !this.workspace.find_replace.options.case_sensitive;
                            this.workspace.refresh_find();
                            cx.notify();
                        })),
                )
                .child(
                    opt_chip("fr-whole", "セル全体と一致", fr.options.whole_cell, &theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.workspace.find_replace.options.whole_cell =
                                !this.workspace.find_replace.options.whole_cell;
                            this.workspace.refresh_find();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    opt_chip("fr-wc", "ワイルドカード（* ?）", fr.options.wildcard, &theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace.find_replace.options.wildcard =
                                !this.workspace.find_replace.options.wildcard;
                            this.workspace.refresh_find();
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap(px(6.))
                .child(button("fr-prev", "前へ", false, &theme).on_click(cx.listener(
                    |this, _, w, cx| {
                        match this.workspace.find_prev() {
                            Ok(true) => {
                                this.grid.ensure_active_visible(&mut this.workspace);
                                this.sync_inputs(w, cx);
                            }
                            Ok(false) => {}
                            Err(err) => this.workspace.set_error(err.to_string()),
                        }
                        cx.notify();
                    },
                )))
                .child(button("fr-next", "次へ", false, &theme).on_click(cx.listener(
                    |this, _, w, cx| {
                        match this.workspace.find_next() {
                            Ok(true) => {
                                this.grid.ensure_active_visible(&mut this.workspace);
                                this.sync_inputs(w, cx);
                            }
                            Ok(false) => {}
                            Err(err) => this.workspace.set_error(err.to_string()),
                        }
                        cx.notify();
                    },
                )))
                .when(replace_mode, |d| {
                    d.child(button("fr-rep1", "置換", false, &theme).on_click(cx.listener(
                        |this, _, w, cx| {
                            match this.workspace.replace_current() {
                                Ok(_) => {
                                    this.grid.ensure_active_visible(&mut this.workspace);
                                    this.sync_inputs(w, cx);
                                }
                                Err(err) => this.workspace.set_error(err.to_string()),
                            }
                            cx.notify();
                        },
                    )))
                    .child(
                        button("fr-repall", "すべて置換", false, &theme).on_click(cx.listener(
                            |this, _, w, cx| {
                                match this.workspace.replace_all() {
                                    Ok(_) => this.sync_inputs(w, cx),
                                    Err(err) => this.workspace.set_error(err.to_string()),
                                }
                                cx.notify();
                            },
                        )),
                    )
                }),
        );

        popup_overlay(panel)
    }
}
