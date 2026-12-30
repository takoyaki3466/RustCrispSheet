//! 表に重ねるもの（グラフ、候補の一覧、入力の案内）と、グラフの設定。

use gpui::{
    AnyElement, App, Context, Div, FontWeight, MouseButton, Role, Window, deferred, div,
    prelude::*, px,
};
use rust_crisp_sheet_core::chart::{ChartKind, StackMode};
use rust_crisp_sheet_core::help::{self, Help};

use crate::charts;
use crate::grid::EDIT_LINE;
use crate::grid::geometry::{COL_HEADER_HEIGHT, GridRect, ROW_HEADER_WIDTH};
use crate::grid::m4::SidePanel;
use crate::grid::m5::{SuggestKind, active_call};
use crate::grid::m6::{
    self, ChartBox, DATA, KINDS, LEGENDS, MAX, MIN, STACKS, TITLE, X_TITLE, Y_TITLE, same_kind,
};
use crate::grid::state::EditOrigin;
use crate::theme::alpha;
use crate::views::Root;
use crate::views::figures::CORNERS;
use crate::views::panels::{chip, section_title};
use crate::views::rail::stack;
use crate::views::rules::{error_text, field};
use crate::widgets::{button, choices, glyph, icon, input_box, switch};

/// 候補の一覧の幅と、1行の高さ。
const LIST_WIDTH: f32 = 220.;
const FUNCTION_LIST_WIDTH: f32 = 380.;
const HINT_MAX_WIDTH: f32 = 380.;
const LIST_ROW: f32 = 28.;
const LIST_HEIGHT: f32 = 236.;

impl Root {
    /// 選んでいるセルの、表の部品の左上からの場所。画面の外なら `None`。
    fn active_rect(&self) -> Option<GridRect> {
        let (w, h) = self.grid.content_size();
        // 数式のあるシートを離れている間は、表の上端に出す。
        if self.workspace.is_peeking() {
            let height = COL_HEADER_HEIGHT + 1.;
            return Some(GridRect { x: ROW_HEADER_WIDTH, y: 0., width: 120., height });
        }
        let view = self.workspace.doc().sheet_view();
        view.sizes.cell_rect_view(
            self.workspace.active_cell(),
            view.scroll,
            self.workspace.current_frozen(),
            self.workspace.hidden_index(),
            w,
            h,
        )
    }

    // ---- グラフ ----

    /// 見えているグラフ。固定した枠とスクロールする部分のそれぞれで切り抜く。
    pub(crate) fn chart_layer(&self) -> Vec<AnyElement> {
        let theme = self.theme;
        let ws = &self.workspace;
        let doc = ws.doc();
        let mut cache = self.grid.charts.borrow_mut();
        cache.update(doc);
        cache
            .items
            .iter()
            .filter_map(|(id, chart, data)| {
                let place = match ws.chart_preview {
                    Some((moving, place)) if moving == *id => place,
                    _ => ChartBox::of(&chart.placement, &doc.sheet_view().sizes, ws.hidden_index()),
                };
                let (width, height) = (place.width as f32, place.height as f32);
                let selected = ws.selected_chart == Some(*id);
                let handles = selected.then(|| self.handles(CORNERS.to_vec(), width, height));
                let inner = div()
                    .child(
                        charts::chart(data.clone(), &theme, width, height)
                            .when(selected, |d| d.border_color(theme.accent)),
                    )
                    .children(handles.into_iter().flatten());
                self.on_grid(place, 0., inner)
            })
            .collect()
    }

    /// 選んだものの角と辺に出すつまみ。`corners` は、左上を 0、右下を 1 とする所。
    pub(crate) fn handles(
        &self,
        corners: Vec<(f32, f32)>,
        width: f32,
        height: f32,
    ) -> impl Iterator<Item = Div> + use<> {
        let theme = self.theme;
        // 小さいものでは、つまみの真ん中を角に合わせて外へ出す。
        let place = move |at: f32, size: f32| {
            if size < 32. { at * size - 4. } else { at * (size - 8.) }
        };
        corners.into_iter().map(move |(a, b)| {
            div()
                .absolute()
                .left(px(place(a, width)))
                .top(px(place(b, height)))
                .size(px(8.))
                .bg(theme.card)
                .border_2()
                .border_color(theme.accent)
        })
    }

    /// シートの上の場所に重ねる。`around` は、枠の外に描く幅。画面の外なら `None`。
    pub(crate) fn on_grid(&self, place: ChartBox, around: f32, inner: Div) -> Option<AnyElement> {
        let ws = &self.workspace;
        let (w, h) = self.grid.content_size();
        let view = ws.doc().sheet_view();
        let frozen = ws.current_frozen();
        let hidden = ws.hidden_index();
        let (_, fw) = view.sizes.frozen_cols_layout(frozen, w);
        let (_, fh) = view.sizes.frozen_rows_layout(frozen, hidden, h);
        let (x, y, fixed) = place.on_screen(&view.sizes, view.scroll, frozen, hidden);
        let (width, height) = (place.width as f32, place.height as f32);
        let left = ROW_HEADER_WIDTH + if fixed.0 { 0. } else { fw };
        let top = COL_HEADER_HEIGHT + if fixed.1 { 0. } else { fh };
        let (right, bottom) = (ROW_HEADER_WIDTH + w, COL_HEADER_HEIGHT + h);
        if x - around >= right
            || y - around >= bottom
            || x + width + around <= left
            || y + height + around <= top
        {
            return None;
        }
        let made = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px((right - left).max(0.)))
            .h(px((bottom - top).max(0.)))
            .overflow_hidden()
            .child(inner.absolute().left(px(x - left)).top(px(y - top)));
        Some(made.into_any_element())
    }

    pub(crate) fn insert_chart(
        &mut self,
        kind: ChartKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.workspace.insert_chart(kind) {
            self.workspace.set_error(err.to_string());
        } else {
            self.workspace.clear_notice();
        }
        self.sync_fields(window, cx);
        cx.notify();
    }

    fn change_chart(
        &mut self,
        change: impl FnOnce(&mut rust_crisp_sheet_core::chart::Chart),
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.workspace.change_chart(change) {
            self.workspace.set_error(err.to_string());
        }
        cx.notify();
    }

    pub(crate) fn chart_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let chart = self.workspace.selected_chart()?;
        let mut panel = stack("chart-panel").child(choices(3).children(
            KINDS.iter().enumerate().map(|(i, &(name, kind))| {
                let on = same_kind(chart.kind, kind);
                chip(("chart-kind", i), name, on, &theme).on_click(cx.listener(
                    move |this, _, window, cx| {
                        if !on {
                            if let Err(err) = this.workspace.set_chart_kind(kind) {
                                this.workspace.set_error(err.to_string());
                            }
                            this.sync_fields(window, cx);
                        }
                        cx.notify();
                    },
                ))
            }),
        ));
        if let ChartKind::Column(now) | ChartKind::Bar(now) = chart.kind {
            panel = panel.child(choices(3).children(STACKS.iter().enumerate().map(
                |(i, &(name, mode)): (usize, &(&'static str, StackMode))| {
                    chip(("stack", i), name, now == mode, &theme).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.change_chart(
                                |chart| match &mut chart.kind {
                                    ChartKind::Column(m) | ChartKind::Bar(m) => *m = mode,
                                    _ => {}
                                },
                                cx,
                            );
                        },
                    ))
                },
            )));
        }
        panel = panel
            .child(field("題", self.field_input(TITLE, cx)))
            .child(field("データの範囲", self.field_input(DATA, cx)));
        if chart.kind != ChartKind::Pie {
            let gridlines = m6::value_axis(&chart).gridlines;
            panel = panel
                .child(section_title("軸", &theme))
                .child(field("横軸の題", self.field_input(X_TITLE, cx)))
                .child(field("縦軸の題", self.field_input(Y_TITLE, cx)))
                .child(
                    field("値の範囲", input_box(&self.field_inputs[MIN], &theme, cx))
                        .child(div().text_size(px(13.)).child("から"))
                        .child(input_box(&self.field_inputs[MAX], &theme, cx)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(px(13.)).child("目盛線"))
                        .child(switch("chart-grid", "目盛線", gridlines, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Err(err) = this.workspace.toggle_chart_gridlines() {
                                    this.workspace.set_error(err.to_string());
                                }
                                cx.notify();
                            }),
                        )),
                );
        }
        let panel = panel
            .child(section_title("凡例", &theme))
            .child(choices(3).children(LEGENDS.iter().enumerate().map(|(i, &(name, position))| {
                chip(("legend", i), name, chart.legend == position, &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.change_chart(|chart| chart.legend = position, cx);
                    },
                ))
            })))
            .children(self.workspace.chart_error.as_deref().map(|e| error_text(e, &theme)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("chart-remove", "グラフを削除", false, &theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Err(err) = this.workspace.remove_chart() {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        }),
                    ))
                    .child(button("chart-apply", "適用", false, &theme).on_click(cx.listener(
                        |this, _, window, cx| {
                            let _ = this.workspace.apply_chart();
                            this.sync_fields(window, cx);
                            cx.notify();
                        },
                    ))),
            );
        Some(panel.into_any_element())
    }

    // ---- 候補の一覧と、入力の案内 ----

    /// 選んだ候補を入れる。
    pub(crate) fn accept_suggest(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.accept_list(index) {
            self.sync_inputs(window, cx);
            window.focus(&self.grid_focus, cx);
        } else if let Some((text, cursor)) = self.workspace.complete_function(index) {
            let bar =
                self.workspace.editing.as_ref().is_some_and(|e| e.origin == EditOrigin::FormulaBar);
            self.workspace.on_input_changed(text.clone(), false, bar);
            for input in [&self.cell_input, &self.formula_input] {
                input.update(cx, |input, cx| input.set_text_at(&text, cursor, window, cx));
            }
        }
        cx.notify();
    }

    /// いま打っている関数の説明と、強調する引数の番号（`help.arguments()` の位置）。
    pub(crate) fn active_argument_hint(&self, cx: &App) -> Option<(&'static Help, Option<usize>)> {
        let ws = &self.workspace;
        let edit = ws.editing.as_ref()?;
        if ws.suggest.is_some() || edit.composing {
            return None;
        }
        let view = self.editor(edit).read(cx);
        if view.is_composing() {
            return None;
        }
        let call = active_call(view.text(), view.cursor_offset())?;
        let help = help::find(&call.name)?;
        Some((help, help.argument_at(call.argument)))
    }

    fn argument_hint_overlay(
        &self,
        rect: GridRect,
        height: f32,
        right: f32,
        bottom: f32,
        cx: &App,
    ) -> Option<AnyElement> {
        let (help, current) = self.active_argument_hint(cx)?;
        let theme = self.theme;
        let args: Vec<_> = help.arguments().collect();
        let repeats = args.last().is_some_and(|arg| arg.repeats);
        let meaning = current
            .and_then(|i| args.get(i))
            .map(|arg| arg.meaning)
            .filter(|m| !m.is_empty())
            .or_else(|| args.is_empty().then_some(help.summary).filter(|s| !s.is_empty()));
        let max_width = HINT_MAX_WIDTH.min((right - ROW_HEADER_WIDTH - 4.).max(160.));
        let left = rect.x.max(ROW_HEADER_WIDTH).min((right - max_width).max(ROW_HEADER_WIDTH));
        let hint_height = if meaning.is_some() { 54. } else { 32. };
        let below = rect.y + height + 4.;
        let top = if below + hint_height > bottom && rect.y - hint_height > COL_HEADER_HEIGHT {
            rect.y - hint_height - 4.
        } else {
            below
        };
        let mut signature = div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .text_size(px(12.5))
            .text_color(theme.text)
            .child(div().child(format!("{}(", help.name)));
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                signature = signature.child(div().child(", "));
            }
            let label = if arg.optional { format!("[{}]", arg.name) } else { arg.name.to_owned() };
            signature = signature.child(
                div().when(current == Some(i), |d| d.font_weight(FontWeight::BOLD)).child(label),
            );
        }
        if repeats {
            signature = signature.child(div().child(", ..."));
        }
        signature = signature.child(div().child(")"));
        let hint = div()
            .id("arg-hint")
            .absolute()
            .left(px(left))
            .top(px(top))
            .max_w(px(max_width))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(9.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .shadow_md()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(signature)
            .when_some(meaning, |d, meaning| {
                d.child(div().text_size(px(12.)).text_color(theme.sub).truncate().child(meaning))
            });
        Some(deferred(hint).into_any_element())
    }

    /// セルの下に、候補の一覧・一覧を開くボタン・入力の案内・引数の案内を重ねる。
    pub(crate) fn cell_overlay(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let ws = &self.workspace;
        let mut layers = Vec::new();
        layers.extend(self.region_tip());
        layers.extend(self.note_layer(cx));
        let Some(rect) = self.active_rect() else { return layers };
        let (w, h) = self.grid.content_size();
        let (right, bottom) = (ROW_HEADER_WIDTH + w, COL_HEADER_HEIGHT + h);
        if rect.y + rect.height <= COL_HEADER_HEIGHT || rect.x >= right {
            return layers;
        }
        // 折り返して下へ広がった編集欄に、重ならないようにする。
        let in_cell = ws.editing.as_ref().is_some_and(|e| e.origin != EditOrigin::FormulaBar);
        let lines = if in_cell { self.cell_input.read(cx).line_count() as f32 } else { 1. };
        let height = rect.height.max(26.).max(lines * EDIT_LINE + 6.);

        if let Some(suggest) = &ws.suggest {
            let is_list = matches!(suggest.kind, SuggestKind::List(_));
            let shown = (suggest.items.len() as f32 * LIST_ROW + 8.).min(LIST_HEIGHT);
            let max_width = (right - ROW_HEADER_WIDTH - 4.).max(140.);
            let width = if is_list { LIST_WIDTH } else { FUNCTION_LIST_WIDTH.min(max_width) };
            let left = rect.x.max(ROW_HEADER_WIDTH).min((right - width).max(ROW_HEADER_WIDTH));
            // 下に入らなければ、上に出す。
            let below = rect.y + height + 2.;
            let top = if below + shown > bottom && rect.y - shown > COL_HEADER_HEIGHT {
                rect.y - shown - 2.
            } else {
                below
            };
            let hover = theme.ink(0.05);
            let list = div()
                .id("suggest")
                .role(Role::ListBox)
                .aria_label("候補")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(width))
                .max_h(px(LIST_HEIGHT))
                .p(px(4.))
                .rounded(px(10.))
                .bg(theme.card)
                .border_1()
                .border_color(theme.line)
                .shadow_lg()
                .occlude()
                .overflow_y_scroll()
                .track_scroll(&self.suggest_scroll)
                .children(suggest.items.iter().enumerate().map(|(i, item)| {
                    let on = i == suggest.selected;
                    let note =
                        if is_list { "" } else { suggest.notes.get(i).map_or("", String::as_str) };
                    let is_guess = !is_list && i < suggest.guesses;
                    let aria =
                        if note.is_empty() { item.clone() } else { format!("{item} {note}") };
                    let row = div()
                        .id(("suggest", i))
                        .role(Role::ListBoxOption)
                        .aria_label(aria)
                        .aria_selected(on)
                        .h(px(LIST_ROW))
                        .px(px(8.))
                        .rounded(px(7.))
                        .flex()
                        .items_center()
                        .text_size(px(13.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(alpha(theme.accent, 0.16)))
                        .when(!on, |d| d.hover(move |s| s.bg(hover)))
                        // 押した時点で入れ、入力欄の選択を外さない。
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                window.prevent_default();
                                this.accept_suggest(Some(i), window, cx);
                            }),
                        );
                    if is_list {
                        row.child(div().min_w_0().truncate().child(item.clone()))
                    } else if is_guess {
                        row.justify_between()
                            .gap(px(10.))
                            .child(div().flex_1().min_w_0().truncate().child(item.clone()))
                            .when(!note.is_empty(), |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .max_w(px(120.))
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme.sub)
                                        .child(note.to_owned()),
                                )
                            })
                    } else {
                        row.gap(px(10.)).child(div().flex_none().child(item.clone())).when(
                            !note.is_empty(),
                            |d| {
                                d.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme.sub)
                                        .child(note.to_owned()),
                                )
                            },
                        )
                    }
                }));
            layers.push(deferred(list).into_any_element());
            if !is_list {
                return layers;
            }
        }
        if ws.is_editing() {
            if let Some(hint) = self.argument_hint_overlay(rect, height, right, bottom, cx) {
                layers.push(hint);
            }
            return layers;
        }
        if ws.selected_chart.is_some() || ws.selected_figure().is_some() {
            return layers;
        }
        if ws.active_has_list() {
            // セルの右の外側に置く。右端では、内側に収める。
            let left = (rect.x + rect.width + 2.).min(right - 22.);
            layers.push(
                div()
                    .id("open-list")
                    .role(Role::Button)
                    .aria_label("候補から選ぶ")
                    .absolute()
                    .left(px(left))
                    .top(px(rect.y + (rect.height - 20.).max(0.) * 0.5))
                    .size(px(20.))
                    .rounded(px(5.))
                    .bg(theme.card)
                    .border_1()
                    .border_color(theme.line)
                    .occlude()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .tooltip(crate::widgets::tip("候補から選ぶ（Alt+↓）", theme))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_list(cx);
                        }),
                    )
                    .child(icon(glyph::DOWN, 9.))
                    .into_any_element(),
            );
        }
        if ws.suggest.is_none()
            && let Some(prompt) = ws.active_prompt()
        {
            layers.push(
                div()
                    .absolute()
                    .left(px(rect.x.max(ROW_HEADER_WIDTH).min((right - 260.).max(0.))))
                    .top(px(rect.y + height + 6.))
                    .max_w(px(260.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(9.))
                    .bg(theme.card)
                    .border_1()
                    .border_color(theme.line)
                    .shadow_md()
                    .text_size(px(12.))
                    .when(!prompt.title.is_empty(), |d| {
                        d.child(div().font_weight(FontWeight::SEMIBOLD).child(prompt.title.clone()))
                    })
                    .child(prompt.body)
                    .into_any_element(),
            );
        }
        layers
    }

    pub(crate) fn toggle_list(&mut self, cx: &mut Context<Self>) {
        if self.workspace.suggest.is_some() {
            self.workspace.suggest = None;
        } else if !self.workspace.open_list() {
            self.workspace.set_info("このセルには、選べる候補がありません");
        }
        self.show_suggest();
        cx.notify();
    }

    /// 選んでいる候補が見える所まで、一覧を動かす。
    pub(crate) fn show_suggest(&self) {
        if let Some(suggest) = &self.workspace.suggest {
            self.suggest_scroll.scroll_to_item(suggest.selected);
        }
    }

    /// Esc で、グラフを選ぶのをやめるか、開いている細かい設定を閉じる。
    pub(crate) fn escape_grid(&mut self) {
        let ws = &mut self.workspace;
        if ws.selected_chart.is_some() || ws.selected_figure().is_some() {
            ws.select_chart(None);
        } else if ws.side_panel.is_some() {
            ws.side_panel = None;
            ws.filter_panel = None;
        } else {
            ws.clipboard = None;
        }
        if ws.side_panel == Some(SidePanel::Chart) {
            ws.side_panel = None;
        }
    }
}
