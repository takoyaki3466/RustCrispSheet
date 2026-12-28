//! 右側のポップアップ（条件付き書式・入力規則・CSV の読み方）。

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, Stateful, Window, div, prelude::*, px,
};
use table_editor_core::condition::{Color, Compare, Format, RuleKind};
use table_editor_io::text::Charset;

use crate::grid::m4::SidePanel;
use crate::grid::m5::{
    self, AREA, AVERAGES, BARS, CHECK_KINDS, COMPARES, COND_KINDS, CheckKind, CondEdit, CondKind,
    ERROR, FIRST, FORMATS, PROMPT, SCALES, SECOND, SEVERITIES, TEXT_MATCHES,
};
use crate::grid::state::CsvPanel;
use crate::theme::Theme;
use crate::views::Root;
use crate::views::panels::{chip, popup_overlay, section_title, side_popup_shell};
use crate::widgets::{button, glyph, icon_button, input_box, switch};

/// CSV の区切り。
pub(crate) const SEPARATORS: [(&str, char); 3] =
    [("コンマ", ','), ("タブ", '\t'), ("セミコロン", ';')];

pub(crate) fn separator_name(separator: char) -> String {
    SEPARATORS
        .iter()
        .find(|(_, c)| *c == separator)
        .map_or_else(|| separator.to_string(), |(name, _)| (*name).to_owned())
}

pub(crate) fn paint_of(color: Color) -> gpui::Rgba {
    gpui::Rgba {
        r: f32::from(color.r) / 255.,
        g: f32::from(color.g) / 255.,
        b: f32::from(color.b) / 255.,
        a: 1.,
    }
}

/// 書式の見本。選ぶボタンも兼ねる。
fn sample(
    id: impl Into<gpui::ElementId>,
    name: &'static str,
    selected: bool,
    theme: &Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(name)
        .aria_selected(selected)
        .w(px(52.))
        .h(px(28.))
        .rounded(px(7.))
        .overflow_hidden()
        .border_2()
        .border_color(if selected { theme.accent } else { theme.line })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .cursor_pointer()
}

fn wrap() -> Div {
    div().flex().flex_wrap().gap(px(6.))
}

/// 見出しと入力欄の1行。
pub(crate) fn field(label: &'static str, input: Div) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(div().w(px(76.)).flex_none().text_size(px(13.)).child(label))
        .child(input)
}

pub(crate) fn error_text(message: &str, theme: &Theme) -> Div {
    div().text_size(px(12.)).text_color(theme.danger).child(message.to_owned())
}

fn toggle_row(label: &'static str, control: Stateful<Div>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .child(div().text_size(px(13.)).child(label))
        .child(control)
}

fn actions() -> Div {
    div().flex().items_center().justify_end().gap(px(8.))
}

impl Root {
    pub(crate) fn field_input(&self, index: usize, cx: &mut Context<Self>) -> Div {
        input_box(&self.field_inputs[index], &self.theme, cx)
    }

    /// 編集中の条件を変える。
    fn change_condition(
        change: impl Fn(&mut CondEdit) + 'static,
        cx: &mut Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static {
        cx.listener(move |this, _, _, cx| {
            if let Some(panel) = &mut this.workspace.condition_panel {
                panel.error = None;
                if let Some(edit) = &mut panel.edit {
                    change(edit);
                }
            }
            cx.notify();
        })
    }

    pub(crate) fn open_conditions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.side_panel == Some(SidePanel::Conditions) {
            self.workspace.side_panel = None;
        } else if let Err(err) = self.workspace.open_conditions() {
            self.workspace.set_error(err.to_string());
        }
        self.sync_fields(window, cx);
        cx.notify();
    }

    pub(crate) fn open_validation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.side_panel == Some(SidePanel::Validation) {
            self.workspace.side_panel = None;
        } else if let Err(err) = self.workspace.open_validation() {
            self.workspace.set_error(err.to_string());
        }
        self.sync_fields(window, cx);
        cx.notify();
    }

    pub(crate) fn conditions_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.workspace.condition_panel.as_ref()?;
        Some(match &panel.edit {
            Some(edit) => self.condition_editor(edit, panel.error.as_deref(), cx),
            None => self.condition_list(cx),
        })
    }

    fn condition_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.workspace.side_panel = None;
            cx.notify();
        });
        let hover = theme.ink(0.05);
        let mut order: Vec<_> = self.workspace.condition_rules().into_iter().enumerate().collect();
        order.sort_by_key(|(_, rule)| rule.priority);
        let rows = order.into_iter().map(|(index, rule)| {
            let mark = div()
                .flex_none()
                .w(px(34.))
                .h(px(22.))
                .rounded(px(5.))
                .overflow_hidden()
                .border_1()
                .border_color(theme.line)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.));
            let mark = match &rule.kind {
                RuleKind::Format { format, .. } => format_mark(mark, format),
                RuleKind::ColorScale(scale) => mark.children(
                    [Some(&scale.min), scale.mid.as_ref(), Some(&scale.max)]
                        .into_iter()
                        .flatten()
                        .map(|stop| div().flex_1().h_full().bg(paint_of(stop.color))),
                ),
                RuleKind::DataBar(bar) => {
                    mark.justify_start().child(div().w(px(22.)).h_full().bg(paint_of(bar.color)))
                }
            };
            div()
                .id(("rule", index))
                .role(gpui::Role::Button)
                .aria_label(m5::describe(&rule))
                .min_h(px(44.))
                .px(px(8.))
                .rounded(px(9.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.workspace.edit_condition(Some(index));
                    this.sync_fields(window, cx);
                    cx.notify();
                }))
                .child(mark)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_size(px(13.)).child(m5::describe(&rule)))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.sub)
                                .child(m5::areas_text(&rule.areas)),
                        ),
                )
                .child(
                    icon_button(("rule-del", index), glyph::DELETE, "ルールを削除", false, &theme)
                        .size(px(28.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Err(err) = this.workspace.remove_condition(index) {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        })),
                )
        });
        let panel = side_popup_shell("conditions-panel", "条件付き書式", &theme, close)
            .child(div().flex().flex_col().gap(px(2.)).children(rows))
            .child(actions().child(button("rule-add", "ルールを追加", true, &theme).on_click(
                cx.listener(|this, _, window, cx| {
                    this.workspace.edit_condition(None);
                    this.sync_fields(window, cx);
                    cx.notify();
                }),
            )));
        popup_overlay(panel)
    }

    fn condition_editor(
        &self,
        edit: &CondEdit,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let title = if edit.index.is_some() {
            "条件付き書式の編集"
        } else {
            "条件付き書式の追加"
        };
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.workspace.side_panel = None;
            cx.notify();
        });
        let mut panel = side_popup_shell("condition-editor", title, &theme, close)
            .child(field("範囲", self.field_input(AREA, cx)))
            .child(section_title("条件", &theme))
            .child(wrap().children(COND_KINDS.iter().enumerate().map(|(i, &(name, kind))| {
                chip(("kind", i), name, edit.kind == kind, &theme)
                    .on_click(Self::change_condition(move |edit| edit.kind = kind, cx))
            })));

        match edit.kind {
            CondKind::Compare => {
                panel = panel.child(wrap().children(COMPARES.iter().enumerate().map(
                    |(i, &(name, op))| {
                        chip(("op", i), name, edit.op == op, &theme)
                            .on_click(Self::change_condition(move |edit| edit.op = op, cx))
                    },
                )));
                panel = if edit.has_second() {
                    panel
                        .child(field("最小値", self.field_input(FIRST, cx)))
                        .child(field("最大値", self.field_input(SECOND, cx)))
                } else {
                    panel.child(field("値", self.field_input(FIRST, cx)))
                };
            }
            CondKind::Text => {
                panel = panel
                    .child(wrap().children(TEXT_MATCHES.iter().enumerate().map(
                        |(i, &(name, op))| {
                            chip(("text-op", i), name, edit.text_op == op, &theme)
                                .on_click(Self::change_condition(move |edit| edit.text_op = op, cx))
                        },
                    )))
                    .child(field("文字", self.field_input(FIRST, cx)));
            }
            CondKind::Rank => {
                panel = panel
                    .child(
                        wrap()
                            .children(
                                [("上位", true), ("下位", false)].into_iter().enumerate().map(
                                    |(i, (name, top))| {
                                        chip(("top", i), name, edit.top == top, &theme).on_click(
                                            Self::change_condition(move |edit| edit.top = top, cx),
                                        )
                                    },
                                ),
                            )
                            .child(div().w(px(8.)))
                            .children([("件", false), ("%", true)].into_iter().enumerate().map(
                                |(i, (name, percent))| {
                                    chip(("unit", i), name, edit.percent == percent, &theme)
                                        .on_click(Self::change_condition(
                                            move |edit| edit.percent = percent,
                                            cx,
                                        ))
                                },
                            )),
                    )
                    .child(field("数", self.field_input(FIRST, cx)));
            }
            CondKind::Average => {
                panel = panel.child(wrap().children(AVERAGES.iter().enumerate().map(
                    |(i, &(name, average))| {
                        chip(("average", i), name, edit.average == average, &theme).on_click(
                            Self::change_condition(move |edit| edit.average = average, cx),
                        )
                    },
                )));
            }
            CondKind::Formula => {
                panel = panel.child(field("数式", self.field_input(FIRST, cx)));
            }
            _ => {}
        }

        panel = match edit.kind {
            CondKind::Scale => panel.child(section_title("色", &theme)).child(wrap().children(
                SCALES.iter().enumerate().map(|(i, &(name, colors))| {
                    let scale = m5::preset_scale(colors);
                    let on = edit.scale == scale;
                    sample(("scale", i), name, on, &theme)
                        .children(colors.iter().map(|&c| div().flex_1().h_full().bg(gpui::rgb(c))))
                        .on_click(Self::change_condition(
                            move |edit| edit.scale = scale.clone(),
                            cx,
                        ))
                }),
            )),
            CondKind::Bar => panel.child(section_title("色", &theme)).child(wrap().children(
                BARS.iter().enumerate().map(|(i, &(name, color))| {
                    let on = paint_of(edit.bar.color) == gpui::rgb(color);
                    sample(("bar", i), name, on, &theme)
                        .justify_start()
                        .child(div().w(px(32.)).h_full().bg(gpui::rgb(color)))
                        .on_click(Self::change_condition(
                            move |edit| edit.bar.color = m5::preset_bar(color).color,
                            cx,
                        ))
                }),
            )),
            _ => panel
                .child(section_title("書式", &theme))
                .child(wrap().children(FORMATS.iter().enumerate().map(|(i, &preset)| {
                    let format = m5::preset_format(preset);
                    let on = (edit.format.fill, edit.format.text) == (format.fill, format.text);
                    sample(("format", i), preset.0, on, &theme)
                        .bg(gpui::rgb(preset.1))
                        .text_color(gpui::rgb(preset.2))
                        .child("あ1")
                        .on_click(Self::change_condition(
                            move |edit| {
                                edit.format.fill = format.fill;
                                edit.format.text = format.text;
                            },
                            cx,
                        ))
                })))
                .child(
                    wrap()
                        .child(
                            chip("cond-bold", "太字", edit.format.bold == Some(true), &theme)
                                .on_click(Self::change_condition(
                                    |edit| flip(&mut edit.format.bold),
                                    cx,
                                )),
                        )
                        .child(
                            chip("cond-italic", "斜体", edit.format.italic == Some(true), &theme)
                                .on_click(Self::change_condition(
                                    |edit| flip(&mut edit.format.italic),
                                    cx,
                                )),
                        )
                        .child(
                            chip(
                                "cond-strike",
                                "取り消し線",
                                edit.format.strike == Some(true),
                                &theme,
                            )
                            .on_click(Self::change_condition(
                                |edit| flip(&mut edit.format.strike),
                                cx,
                            )),
                        ),
                )
                .child(toggle_row(
                    "当てはまったら、後のルールを使わない",
                    switch("cond-stop", "当てはまったら、後のルールを使わない", edit.stop, &theme)
                        .on_click(Self::change_condition(|edit| edit.stop = !edit.stop, cx)),
                )),
        };

        let panel = panel.children(error.map(|message| error_text(message, &theme))).child(
            actions()
                .child(button("cond-back", "キャンセル", false, &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        let none = this.workspace.condition_rules().is_empty();
                        if let Some(panel) = &mut this.workspace.condition_panel {
                            panel.edit = None;
                            panel.error = None;
                        }
                        if none {
                            this.workspace.side_panel = None;
                        }
                        cx.notify();
                    },
                )))
                .child(button("cond-apply", "適用", true, &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        let _ = this.workspace.apply_condition();
                        cx.notify();
                    },
                ))),
        );
        popup_overlay(panel)
    }

    pub(crate) fn validation_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let check = self.workspace.check_panel.as_ref()?;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.workspace.side_panel = None;
            cx.notify();
        });
        let mut panel = side_popup_shell("validation-panel", "入力規則", &theme, close)
            .child(field("範囲", self.field_input(AREA, cx)))
            .child(section_title("入力できるもの", &theme))
            .child(wrap().children(CHECK_KINDS.iter().enumerate().map(|(i, &(name, kind))| {
                chip(("check", i), name, check.kind == kind, &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(check) = &mut this.workspace.check_panel {
                            check.kind = kind;
                            check.error = None;
                        }
                        cx.notify();
                    },
                ))
            })));
        if check.compares() {
            panel = panel.child(wrap().children(COMPARES.iter().enumerate().map(
                |(i, &(name, op)): (usize, &(&'static str, Compare))| {
                    chip(("check-op", i), name, check.op == op, &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(check) = &mut this.workspace.check_panel {
                                check.op = op;
                                check.error = None;
                            }
                            cx.notify();
                        },
                    ))
                },
            )));
        }
        panel = if check.has_second() {
            panel
                .child(field("最小値", self.field_input(FIRST, cx)))
                .child(field("最大値", self.field_input(SECOND, cx)))
        } else {
            let label = match check.kind {
                CheckKind::List => "候補",
                CheckKind::Formula => "数式",
                _ => "値",
            };
            let input = self.field_input(FIRST, cx);
            let input = if check.kind == CheckKind::List {
                input.child(
                    div()
                        .id("list-help")
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.sub)
                        .tooltip(crate::widgets::tip(
                            "コンマで区切って並べるか、=A1:A5 のように範囲を指定します",
                            theme,
                        ))
                        .child("書き方"),
                )
            } else {
                input
            };
            panel.child(field(label, input))
        };
        let panel = panel
            .child(toggle_row(
                "空のセルを許す",
                switch("check-blank", "空のセルを許す", check.allow_blank, &theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(check) = &mut this.workspace.check_panel {
                            check.allow_blank = !check.allow_blank;
                        }
                        cx.notify();
                    }),
                ),
            ))
            .child(section_title("合わない入力", &theme))
            .child(wrap().children(SEVERITIES.iter().enumerate().map(|(i, &(name, severity))| {
                chip(("severity", i), name, check.severity == severity, &theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(check) = &mut this.workspace.check_panel {
                            check.severity = severity;
                        }
                        cx.notify();
                    }),
                )
            })))
            .child(field("知らせる文", self.field_input(ERROR, cx)))
            .child(field("入力の案内", self.field_input(PROMPT, cx)))
            .children(check.error.as_deref().map(|message| error_text(message, &theme)))
            .child(
                actions()
                    .when(check.exists, |d| {
                        d.child(button("check-remove", "規則を外す", false, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Err(message) = this.workspace.remove_validation()
                                    && let Some(check) = &mut this.workspace.check_panel
                                {
                                    check.error = Some(message);
                                }
                                cx.notify();
                            }),
                        ))
                    })
                    .child(button("check-apply", "適用", true, &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            let _ = this.workspace.apply_validation();
                            cx.notify();
                        },
                    ))),
            );
        Some(popup_overlay(panel))
    }

    // ---- CSV ----

    pub(crate) fn open_csv_panel(&mut self, cx: &mut Context<Self>) {
        if self.workspace.side_panel == Some(SidePanel::Csv) {
            self.workspace.side_panel = None;
        } else if let Some(style) = self.workspace.doc().csv_style() {
            let doc_id = self.workspace.doc().id;
            self.workspace.csv_panel = Some(CsvPanel { doc_id, style });
            self.workspace.side_panel = Some(SidePanel::Csv);
        }
        cx.notify();
    }

    pub(crate) fn csv_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let csv = self.workspace.csv_panel.as_ref()?;
        let doc = self.workspace.doc();
        let can_reopen = doc.path.is_some() && !doc.is_dirty() && self.file_job.is_none();
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.workspace.side_panel = None;
            cx.notify();
        });
        let panel = side_popup_shell("csv-panel", "CSV の読み書き", &theme, close)
            .child(section_title("文字コード", &theme))
            .child(wrap().children(Charset::CHOICES.into_iter().enumerate().map(|(i, charset)| {
                chip(("charset", i), charset.name(), csv.style.charset == charset, &theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if let Some(csv) = &mut this.workspace.csv_panel {
                            csv.style.charset = charset;
                        }
                        cx.notify();
                    }),
                )
            })))
            .child(section_title("区切り", &theme))
            .child(wrap().children(SEPARATORS.into_iter().enumerate().map(
                |(i, (name, separator))| {
                    chip(("separator", i), name, csv.style.separator == separator, &theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(csv) = &mut this.workspace.csv_panel {
                                csv.style.separator = separator;
                            }
                            cx.notify();
                        }),
                    )
                },
            )))
            .when(doc.is_dirty(), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.sub)
                        .child("変更を保存すると、開き直せます"),
                )
            })
            .child(
                actions()
                    .child(button("csv-save", "保存に使う", false, &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Some(csv) = this.workspace.csv_panel.clone() {
                                if this.workspace.doc_mut().set_csv_style(csv.style) {
                                    this.workspace.side_panel = None;
                                    this.workspace
                                        .set_info("次の保存から、この文字コードと区切りを使います");
                                } else {
                                    this.workspace.set_error("保存中のため変更できません");
                                }
                            }
                            cx.notify();
                        },
                    )))
                    .child(
                        button("csv-reopen", "開き直す", true, &theme)
                            .when(!can_reopen, |d| d.opacity(0.4))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if can_reopen {
                                    this.reopen_csv(window, cx);
                                }
                            })),
                    ),
            );
        Some(popup_overlay(panel))
    }
}

fn flip(value: &mut Option<bool>) {
    *value = if *value == Some(true) { None } else { Some(true) };
}

fn format_mark(mark: Div, format: &Format) -> Div {
    mark.when_some(format.fill, |d, color| d.bg(paint_of(color)))
        .when_some(format.text, |d, color| d.text_color(paint_of(color)))
        .when(format.bold == Some(true), |d| d.font_weight(FontWeight::BOLD))
        .when(format.italic == Some(true), |d| d.italic())
        .when(format.strike == Some(true), |d| d.line_through())
        .child("あ1")
}
