//! コマンド検索パレット（Ctrl+K）、結合確認画面（P8）、およびコマンド実行の配線。

use gpui::{
    AnimationExt as _, AnyElement, ClickEvent, Context, Focusable, MouseButton, Role, Window, div,
    prelude::*, px,
};
use rust_crisp_sheet_core::ColumnKind;
use rust_crisp_sheet_core::chart::{ChartKind, StackMode};
use rust_crisp_sheet_core::style::{Horizontal, StylePatch};
use rust_crisp_sheet_core::{Axis, sort};

use crate::grid::commands::{CommandId, search_commands};
use crate::grid::sections::{Group, Section};
use crate::grid::state::WorkspaceState;
use crate::views::{Root, centered, sheet};
use crate::widgets::{button, input_box, motion};

impl Root {
    pub(crate) fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.commit_before_action().is_err() {
            cx.notify();
            return;
        }
        self.workspace.palette.open_fresh();
        self.palette_input.update(cx, |i, cx| i.clear_silent(window, cx));
        let focus = self.palette_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.palette.close();
        window.focus(&self.grid_focus, cx);
        cx.notify();
    }

    pub(crate) fn open_find_panel(
        &mut self,
        replace_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.workspace.open_find(replace_mode) {
            self.workspace.set_error(err.to_string());
            cx.notify();
            return;
        }
        let q = self.workspace.find_replace.query.clone();
        let r = self.workspace.find_replace.replacement.clone();
        self.find_input.update(cx, |i, cx| i.set_text_silent(&q, false, window, cx));
        self.replace_input.update(cx, |i, cx| i.set_text_silent(&r, true, window, cx));
        let focus = self.find_input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn open_filter_for_column(
        &mut self,
        column: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.workspace.open_filter_panel(column) {
            self.workspace.set_error(err.to_string());
            cx.notify();
            return;
        }
        if let Some(p) = &self.workspace.filter_panel {
            let s = p.search.clone();
            let v1 = match p.cond_kind {
                crate::grid::m4::FilterCondKind::Number => p.num_val.clone(),
                crate::grid::m4::FilterCondKind::Text => p.text_val.clone(),
                crate::grid::m4::FilterCondKind::TopBottom => p.top_count.clone(),
                _ => String::new(),
            };
            let v2 = p.num_val2.clone();
            self.filter_search_input.update(cx, |i, cx| i.set_text_silent(&s, true, window, cx));
            self.filter_val1_input.update(cx, |i, cx| i.set_text_silent(&v1, true, window, cx));
            self.filter_val2_input.update(cx, |i, cx| i.set_text_silent(&v2, true, window, cx));
        }
        cx.notify();
    }

    /// コマンド検索・メニューからすべてのコマンドを実行する。
    pub(crate) fn execute_command(
        &mut self,
        id: CommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_busy = self.file_job.is_some() || self.paste_control.is_some();
        let ctx = self.workspace.command_context(is_busy);
        if let Some(reason) = crate::grid::commands::disabled_reason(id, &ctx) {
            self.workspace.set_error(reason);
            cx.notify();
            return;
        }
        self.workspace.palette.close();
        if id != CommandId::DeleteNote && !self.commit_note(cx) {
            return;
        }

        let err: Option<String> = match id {
            CommandId::ToggleBold => self.workspace.toggle_bold().err().map(|e| e.to_string()),
            CommandId::ToggleItalic => self.workspace.toggle_italic().err().map(|e| e.to_string()),
            CommandId::ToggleUnderline => {
                self.workspace.toggle_underline().err().map(|e| e.to_string())
            }
            CommandId::ToggleStrikethrough => {
                self.workspace.toggle_strikethrough().err().map(|e| e.to_string())
            }
            CommandId::OpenFormat => {
                self.workspace.palette.close();
                self.open_section(Section::Text, window, cx);
                None
            }
            CommandId::AlignLeft => self
                .workspace
                .apply_style_patch(&StylePatch {
                    horizontal: Some(Horizontal::Left),
                    ..Default::default()
                })
                .err()
                .map(|e| e.to_string()),
            CommandId::AlignCenter => self
                .workspace
                .apply_style_patch(&StylePatch {
                    horizontal: Some(Horizontal::Center),
                    ..Default::default()
                })
                .err()
                .map(|e| e.to_string()),
            CommandId::AlignRight => self
                .workspace
                .apply_style_patch(&StylePatch {
                    horizontal: Some(Horizontal::Right),
                    ..Default::default()
                })
                .err()
                .map(|e| e.to_string()),
            CommandId::CenterAcross => {
                self.workspace.set_center_across().err().map(|e| e.to_string())
            }
            CommandId::ToggleWrap => self.workspace.toggle_wrap().err().map(|e| e.to_string()),
            CommandId::IndentIncrease => {
                self.workspace.adjust_indent(1).err().map(|e| e.to_string())
            }
            CommandId::IndentDecrease => {
                self.workspace.adjust_indent(-1).err().map(|e| e.to_string())
            }
            CommandId::BorderGrid => self
                .workspace
                .set_grid_borders(WorkspaceState::default_thin_border())
                .err()
                .map(|e| e.to_string()),
            CommandId::BorderOuter => self
                .workspace
                .set_outer_border(WorkspaceState::default_thin_border())
                .err()
                .map(|e| e.to_string()),
            CommandId::BorderClear => self.workspace.clear_borders().err().map(|e| e.to_string()),
            CommandId::FormatGeneral => {
                self.workspace.set_number_format(None).err().map(|e| e.to_string())
            }
            CommandId::FormatNumber => {
                self.workspace.set_number_format(Some("#,##0")).err().map(|e| e.to_string())
            }
            CommandId::FormatCurrency => {
                self.workspace.set_number_format(Some("¥#,##0")).err().map(|e| e.to_string())
            }
            CommandId::FormatPercent => {
                self.workspace.set_number_format(Some("0.0%")).err().map(|e| e.to_string())
            }
            CommandId::FormatDate => {
                self.workspace.set_number_format(Some("yyyy/m/d")).err().map(|e| e.to_string())
            }
            CommandId::MergeCells => self.workspace.request_merge().err(),
            CommandId::UnmergeCells => {
                self.workspace.unmerge_selection().err().map(|e| e.to_string())
            }
            CommandId::SortAscending => {
                self.workspace.quick_sort(sort::Order::Ascending).err().map(|e| e.to_string())
            }
            CommandId::SortDescending => {
                self.workspace.quick_sort(sort::Order::Descending).err().map(|e| e.to_string())
            }
            CommandId::OpenSort => self.workspace.open_sort_panel().err().map(|e| e.to_string()),
            CommandId::ToggleFilter => self.workspace.toggle_filter().err().map(|e| e.to_string()),
            CommandId::ClearFilter => self.workspace.clear_filter().err().map(|e| e.to_string()),
            CommandId::OpenWriting => {
                self.open_writing(window, cx);
                return;
            }
            CommandId::ToggleFormula => {
                self.toggle_formula(window, cx);
                return;
            }
            CommandId::OpenFind => {
                self.open_find_panel(false, window, cx);
                return;
            }
            CommandId::OpenReplace => {
                self.open_find_panel(true, window, cx);
                return;
            }
            CommandId::FreezeTopRow => self.workspace.freeze_top_row().err().map(|e| e.to_string()),
            CommandId::FreezeFirstCol => {
                self.workspace.freeze_first_col().err().map(|e| e.to_string())
            }
            CommandId::FreezeAtActive => {
                self.workspace.freeze_at_active().err().map(|e| e.to_string())
            }
            CommandId::Unfreeze => self.workspace.unfreeze().err().map(|e| e.to_string()),
            CommandId::Undo => self.workspace.undo().err().map(|e| e.to_string()),
            CommandId::Redo => self.workspace.redo().err().map(|e| e.to_string()),
            CommandId::Copy => {
                self.do_copy(false, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::Cut => {
                self.do_copy(true, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::Paste => {
                self.do_paste(window, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::FillDown => self.workspace.fill_down().err().map(|e| e.to_string()),
            CommandId::FillRight => self.workspace.fill_right().err().map(|e| e.to_string()),
            CommandId::ClearCells => self.workspace.clear_selection().err().map(|e| e.to_string()),
            CommandId::InsertRows => {
                self.workspace.insert_lines(Axis::Rows).err().map(|e| e.to_string())
            }
            CommandId::DeleteRows => {
                self.workspace.delete_lines(Axis::Rows).err().map(|e| e.to_string())
            }
            CommandId::InsertCols => {
                self.workspace.insert_lines(Axis::Columns).err().map(|e| e.to_string())
            }
            CommandId::DeleteCols => {
                self.workspace.delete_lines(Axis::Columns).err().map(|e| e.to_string())
            }
            CommandId::HideRows => {
                self.workspace.set_lines_hidden(Axis::Rows, true).err().map(|e| e.to_string())
            }
            CommandId::ShowRows => {
                self.workspace.set_lines_hidden(Axis::Rows, false).err().map(|e| e.to_string())
            }
            CommandId::HideCols => {
                self.workspace.set_lines_hidden(Axis::Columns, true).err().map(|e| e.to_string())
            }
            CommandId::ShowCols => {
                self.workspace.set_lines_hidden(Axis::Columns, false).err().map(|e| e.to_string())
            }
            CommandId::InsertPicture => {
                self.pick_picture(window, cx);
                return;
            }
            CommandId::InsertShape(kind) => {
                self.insert_shape(kind, window, cx);
                return;
            }
            CommandId::EditNote => {
                self.edit_note(window, cx);
                return;
            }
            CommandId::DeleteNote => {
                self.delete_note(cx);
                None
            }
            CommandId::ShowNotes => {
                self.show_group(Group::Notes, window, cx);
                None
            }
            CommandId::AddName => {
                self.start_name(None, window, cx);
                return;
            }
            CommandId::Print => {
                self.open_print(window, cx);
                return;
            }
            CommandId::MakeTable => {
                self.make_table(window, cx);
                return;
            }
            CommandId::MakePivot => {
                self.start_pivot(window, cx);
                return;
            }
            CommandId::RefreshPivot => {
                self.refresh_pivot(window, cx);
                return;
            }
            CommandId::ShowNames => {
                self.show_group(Group::Names, window, cx);
                None
            }
            CommandId::OpenConditions => {
                self.workspace.side_panel = None;
                self.open_conditions(window, cx);
                None
            }
            CommandId::OpenValidation => {
                self.workspace.side_panel = None;
                self.open_validation(window, cx);
                None
            }
            CommandId::OpenList => {
                self.toggle_list(cx);
                None
            }
            CommandId::KindAuto => {
                self.workspace.set_column_kind(ColumnKind::Auto).err().map(|e| e.to_string())
            }
            CommandId::KindText => {
                self.workspace.set_column_kind(ColumnKind::Text).err().map(|e| e.to_string())
            }
            CommandId::KindNumber => {
                self.workspace.set_column_kind(ColumnKind::Number).err().map(|e| e.to_string())
            }
            CommandId::KindDate => {
                self.workspace.set_column_kind(ColumnKind::Date).err().map(|e| e.to_string())
            }
            CommandId::ChartColumn => {
                self.insert_chart(ChartKind::Column(StackMode::Clustered), window, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::ChartBar => {
                self.insert_chart(ChartKind::Bar(StackMode::Clustered), window, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::ChartLine => {
                self.insert_chart(ChartKind::Line, window, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::ChartPie => {
                self.insert_chart(ChartKind::Pie, window, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::ChartScatter => {
                self.insert_chart(ChartKind::Scatter, window, cx);
                window.focus(&self.grid_focus, cx);
                return;
            }
            CommandId::OpenCsv => {
                self.workspace.side_panel = None;
                self.open_csv_panel(cx);
                None
            }
            CommandId::AddSheet => self.workspace.add_sheet().err().map(|e| e.to_string()),
            CommandId::NewBook => self.workspace.new_book().err().map(|e| e.to_string()),
            CommandId::OpenBook => {
                self.start_open_dialog(window, cx);
                return;
            }
            CommandId::SaveBook => {
                let id = self.workspace.doc().id;
                self.start_save_doc(id, false, window, cx);
                return;
            }
            CommandId::SaveBookAs => {
                let id = self.workspace.doc().id;
                self.start_save_doc(id, true, window, cx);
                return;
            }
            CommandId::OpenSettings => {
                self.open_section(Section::Settings, window, cx);
                None
            }
        };

        if let Some(msg) = err {
            self.workspace.set_error(msg);
        } else {
            self.sync_inputs(window, cx);
        }
        window.focus(&self.grid_focus, cx);
        cx.notify();
    }

    pub(crate) fn command_palette_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let is_busy = self.file_job.is_some() || self.paste_control.is_some();
        let ctx = self.workspace.command_context(is_busy);
        let matches = search_commands(&self.workspace.palette.query, &ctx);
        let selected = self.workspace.palette.selected.min(matches.len().saturating_sub(1));
        let hover = theme.ink(0.05);

        let items: Vec<_> = matches
            .iter()
            .take(18)
            .enumerate()
            .map(|(idx, m)| {
                let id = m.entry.id;
                let disabled = m.disabled_reason.is_some();
                let is_sel = idx == selected;
                div()
                    .id(("cmd", idx))
                    .role(Role::Button)
                    .aria_label(m.entry.name)
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .when(!disabled, |d| d.cursor_pointer())
                    .when(is_sel, |d| d.bg(theme.ink(0.08)))
                    .when(!is_sel && !disabled, |d| d.hover(move |s| s.bg(hover)))
                    .when(disabled, |d| d.opacity(0.55))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.execute_command(id, w, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(div().text_size(px(13.)).child(m.entry.name))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(theme.sub)
                                            .child(m.entry.category),
                                    ),
                            )
                            .when_some(m.disabled_reason.clone(), |d, reason| {
                                d.child(
                                    div().text_size(px(11.5)).text_color(theme.sub).child(reason),
                                )
                            }),
                    )
                    .when_some(m.entry.shortcut, |d, sc| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(theme.ink(0.06))
                                .text_size(px(11.5))
                                .font_family("BIZ UDGothic")
                                .text_color(theme.sub)
                                .child(sc),
                        )
                    })
            })
            .collect();

        let card = div()
            .id("command-palette")
            .role(Role::Dialog)
            .aria_label("コマンド検索")
            .w(px(520.))
            .max_h(px(460.))
            .p(px(12.))
            .rounded(px(14.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(input_box(&self.palette_input, &theme, cx))
            .child(
                div()
                    .id("palette-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(items.is_empty(), |d| {
                        d.child(
                            div()
                                .p(px(12.))
                                .text_size(px(12.5))
                                .text_color(theme.sub)
                                .child("当てはまる操作がありません"),
                        )
                    })
                    .children(items),
            );

        div()
            .absolute()
            .inset_0()
            .pt(px(84.))
            .occlude()
            .bg(gpui::black().opacity(0.18))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.close_command_palette(w, cx);
                }),
            )
            .flex()
            .items_start()
            .justify_center()
            .child(card.with_animation("pal-in", motion::ease(200), |d, p| {
                d.mt(px(-6. * (1. - p))).opacity(p)
            }))
            .into_any_element()
    }

    /// セル結合の確認画面（P8：「選択範囲内で中央」を先に勧め、消えるセルがあれば数を示す）。
    pub(crate) fn merge_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.workspace.merge_prompt.as_ref()?;
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.workspace.merge_prompt = None;
            cx.notify();
        });
        let clear_count = prompt.values_to_clear;
        let overlap = prompt.overlap_reason.clone();
        let merge_label = if clear_count > 0 {
            format!("{clear_count}個の中身を消して結合する")
        } else {
            "セルを結合する".to_owned()
        };

        let card = sheet("merge-confirm-card", "セルを結合しますか", &theme, close)
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.text)
                    .child("「選択範囲内で中央」にすると、見た目は中央揃えのまま、並べ替えやフィルターが壊れません。"),
            )
            .when(clear_count > 0, |d| {
                d.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.danger)
                        .child(format!(
                            "結合すると、左上以外の {clear_count} 個のセルの中身が消えます。"
                        )),
                )
            })
            .when_some(overlap.clone(), |d, reason| {
                d.child(div().text_size(px(12.5)).text_color(theme.danger).child(reason))
            })
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("merge-cancel", "キャンセル", false, &theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.workspace.merge_prompt = None;
                            cx.notify();
                        }),
                    ))
                    .when(overlap.is_none(), |d| {
                        d.child(button("merge-do", merge_label, false, &theme).on_click(
                            cx.listener(move |this, _, w, cx| {
                                match this.workspace.confirm_merge_cells(clear_count > 0) {
                                    Ok(_) => this.sync_inputs(w, cx),
                                    Err(err) => this.workspace.set_error(err.to_string()),
                                }
                                cx.notify();
                            }),
                        ))
                    })
                    .child(
                        button("merge-prefer-center", "選択範囲内で中央にする（おすすめ）", true, &theme)
                            .on_click(cx.listener(|this, _, w, cx| {
                                if let Err(err) = this.workspace.set_center_across() {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.sync_inputs(w, cx);
                                }
                                cx.notify();
                            })),
                    ),
            );

        Some(centered("merge-confirm", card))
    }
}
