//! ピボットテーブルの画面（Q6）。作る、見出しを割り当てる、項目を選ぶ、更新する、消す。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    AnyElement, ClickEvent, Context, Focusable, Role, Stateful, Task, Toggled, Window, div,
    prelude::*, px,
};
use rust_crisp_sheet_core::address::{MAX_COLUMNS, Pos};
use rust_crisp_sheet_core::pivot::{
    Field, Header, Item, Items, Measure, Part, Pivot, Report, Setup, State, Summary,
};
use rust_crisp_sheet_core::{Area, Book};

use crate::grid::m4::detect_table_area;
use crate::grid::sections::{Group, Section};
use crate::views::Root;
use crate::views::history::quiet;
use crate::views::panels::chip;
use crate::views::rail::wide_button;
use crate::widgets::{
    button, choices, glyph, icon, icon_button, input_box, link, segment, segments, tip,
};

/// 選ぶセルが動いている間は、元の表を読み始めない。
const SETTLE: Duration = Duration::from_millis(150);
/// 一覧に並べる数の上限。残りは、文字で絞って出す。
const SHOWN: usize = 200;
/// 項目がこれより多ければ、絞る欄を出す。
const MANY: usize = 12;

/// 見出しを置く所。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Rows,
    Columns,
    Values,
    Filters,
}

impl Slot {
    const ALL: [Self; 4] = [Self::Rows, Self::Columns, Self::Values, Self::Filters];

    fn name(self) -> &'static str {
        match self {
            Self::Rows => "行",
            Self::Columns => "列",
            Self::Values => "値",
            Self::Filters => "絞り込み",
        }
    }

    fn fields(self, setup: &mut Setup) -> &mut Vec<Field> {
        match self {
            Self::Columns => &mut setup.columns,
            Self::Filters => &mut setup.filters,
            _ => &mut setup.rows,
        }
    }

    fn known(self, setup: &Setup) -> &[Field] {
        match self {
            Self::Rows => &setup.rows,
            Self::Columns => &setup.columns,
            Self::Filters => &setup.filters,
            Self::Values => &[],
        }
    }
}

/// どのブックの、どのシートの、どのピボットテーブルか。
type Place = (u64, usize, u32);

#[derive(Default)]
pub(crate) struct PivotView {
    /// 作る前の設定を出しているブックと、今のシートに置くか。
    pub(crate) making: Option<(u64, bool)>,
    /// 中を開いている見出しか値。
    pub(crate) open: Option<(Slot, usize)>,
    /// 「元の表」の欄に出しているもの。
    source: Option<(Place, String)>,
    /// 元の表を調べた結果と、そのときの変更の番号。
    pub(crate) known: Option<(Place, u64, Result<State, String>)>,
    key: Option<(Place, u64)>,
    /// 古いと知らせたもの。
    told: Option<Place>,
    /// 裏の処理でブックを読めない間も見せる、選んでいるピボットテーブル。
    current: Option<(u64, usize, Pivot)>,
    cancel: Arc<AtomicBool>,
    task: Option<Task<()>>,
}

impl PivotView {
    /// 操作に譲るため、裏の集計をやめる。次に描くときに始め直す。
    pub(crate) fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// 見出しを `slot` に置く。もうあれば外し、ほかの所にあれば移す。
fn toggle(setup: &mut Setup, slot: Slot, header: &Header, part: Part) {
    if slot == Slot::Values {
        let before = setup.values.len();
        setup.values.retain(|value| !same(&value.name, &header.name));
        if setup.values.len() == before {
            let summary = if header.is_number { Summary::Sum } else { Summary::Count };
            setup.values.push(Measure::new(&header.name, summary));
        }
        return;
    }
    let here = |field: &Field| same(&field.name, &header.name) && field.part == part;
    if slot.known(setup).iter().any(here) {
        slot.fields(setup).retain(|field| !here(field));
        return;
    }
    let mut moved = Field::new(&header.name, part);
    for from in [Slot::Rows, Slot::Columns, Slot::Filters] {
        from.fields(setup).retain(|field| {
            if here(field) {
                moved = Field { only: None, ..field.clone() };
            }
            // 日付そのままと、年や月とは、同時に置けない。
            let mixed = same(&field.name, &header.name)
                && (field.part == Part::Whole) != (part == Part::Whole);
            !here(field) && !mixed
        });
    }
    let fields = slot.fields(setup);
    // 年は、同じ日付の月より前に置く。
    let month = fields
        .iter()
        .position(|field| same(&field.name, &header.name) && field.part == Part::Month)
        .filter(|_| part == Part::Year);
    fields.insert(month.unwrap_or(fields.len()), moved);
}

/// 項目を出すか、隠すかを切り替える。
fn toggle_item(field: &mut Field, all: &[Item], item: &Item) {
    if let Some(only) = field.only.take() {
        field.hidden = all.iter().filter(|item| **item != only).cloned().collect();
    }
    let before = field.hidden.len();
    field.hidden.retain(|hidden| hidden != item);
    if field.hidden.len() == before {
        field.hidden.push(item.clone());
    }
}

impl Root {
    /// 選んでいるセルのあるピボットテーブル。
    pub(crate) fn current_pivot(&self) -> Option<Pivot> {
        let doc = self.workspace.doc();
        let at = self.workspace.active_cell();
        let read = doc.read_book(|book| book.pivot_at(doc.active_sheet, at).cloned());
        read.unwrap_or_else(|| {
            let (id, sheet, pivot) = self.pivots.current.as_ref()?;
            let is_here = (*id, *sheet) == (doc.id, doc.active_sheet);
            (is_here && pivot.whole().contains(at)).then(|| pivot.clone())
        })
    }

    fn pivot_place(&self, pivot: &Pivot) -> Place {
        let doc = self.workspace.doc();
        (doc.id, doc.active_sheet, pivot.id)
    }

    /// 元の表の列と項目、古くなっていないかを、裏で調べる。描く前に呼ぶ。
    pub(crate) fn follow_pivot(&mut self, window: &Window, cx: &mut Context<Self>) {
        let doc = self.workspace.doc();
        if self.pivots.making.is_some_and(|(id, _)| id != doc.id) {
            self.pivots.making = None;
        }
        let Some(pivot) = self.current_pivot() else {
            // 裏の処理がブックを使っている間は、読めないだけのことがある。
            if doc.read_book(|_| ()).is_some() && self.pivots.key.take().is_some() {
                self.pivots.stop();
                self.pivots.task = None;
                self.pivots.told = None;
            }
            return;
        };
        let place = self.pivot_place(&pivot);
        let key = (place, doc.current_revision());
        let shared = doc.shared_file();
        self.pivots.current = Some((place.0, place.1, pivot.clone()));
        self.pivots.making = None;
        if self.pivots.key.is_none_or(|(known, _)| known != place) {
            self.pivots.open = None;
        }
        let Some(setup) = &pivot.setup else {
            self.pivots.key = Some(key);
            return;
        };
        let source = (place, Book::pivot_source_text(&setup.source));
        let typing = self.pivot_source_input.focus_handle(cx).is_focused(window);
        if self.pivots.source.as_ref() != Some(&source)
            && (!typing || self.pivots.source.as_ref().is_none_or(|(known, _)| *known != place))
        {
            self.pivot_source_input
                .update(cx, |input, cx| input.set_text_silent(&source.1, true, window, cx));
            self.pivots.source = Some(source);
        }
        if self.pivots.key == Some(key) {
            return;
        }
        self.pivots.stop();
        self.pivots.key = Some(key);
        let cancel = Arc::new(AtomicBool::new(false));
        self.pivots.cancel = cancel.clone();
        self.workspace.summing = cancel.clone();
        self.pivots.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let known = cx
                .background_executor()
                .spawn(async move {
                    let stop = || cancel.load(Ordering::Relaxed);
                    let guard = shared.lock().ok()?;
                    let known = guard.book.pivot_state(place.1, place.2, &stop);
                    (!stop()).then(|| known.map_err(|error| error.to_string()))
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                if root.pivots.key != Some(key) {
                    return;
                }
                match known {
                    Some(known) => root.pivot_was_read(key, known),
                    None => root.pivots.key = None,
                }
                cx.notify();
            });
        }));
    }

    fn pivot_was_read(&mut self, key: (Place, u64), known: Result<State, String>) {
        let is_stale = known.as_ref().is_ok_and(|known| known.is_stale);
        self.pivots.known = Some((key.0, key.1, known));
        let panel = self.settings.section == Some(Section::Table)
            && Group::Pivot.is_open(&self.settings.folded, self.workspace.side_panel);
        if !is_stale {
            self.pivots.told = None;
        } else if self.pivots.told != Some(key.0) {
            self.pivots.told = Some(key.0);
            if !panel {
                self.workspace.set_info(
                    "元の表が、このピボットテーブルより新しくなっています。Alt+F5 で更新できます",
                );
            }
        }
    }

    fn change_pivot(&mut self, change: impl FnOnce(&mut Setup), cx: &mut Context<Self>) -> bool {
        let Some(pivot) = self.current_pivot() else { return false };
        let sheet = self.workspace.doc().active_sheet;
        let done = self.workspace.change_book(|book| book.change_pivot(sheet, pivot.id, change));
        self.after_pivot(done, pivot.whole().first, cx)
    }

    /// 小さくなって選んだセルが外に出たら、左上を選ぶ。
    fn after_pivot(
        &mut self,
        done: Result<(), String>,
        first: Pos,
        cx: &mut Context<Self>,
    ) -> bool {
        cx.notify();
        if let Err(error) = done {
            self.workspace.set_error(error);
            return false;
        }
        if self.current_pivot().is_none() {
            self.workspace.select_cell(first, false);
        }
        true
    }

    /// 作る前の設定を出す。もうピボットテーブルの中なら、その設定を見せる。
    pub(crate) fn start_pivot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_edit(window, cx) {
            return;
        }
        self.workspace.wait_for_background();
        if self.current_pivot().is_none() {
            let doc = self.workspace.doc();
            let (id, sheet) = (doc.id, doc.active_sheet);
            let (at, selection) = (self.workspace.active_cell(), self.workspace.selection_area());
            let guess = doc.read_book(|book| {
                let source = match book.table_at(sheet, at) {
                    Some(table) => table.name.clone(),
                    None => {
                        let name = book.sheet_names().nth(sheet).unwrap_or_default().to_owned();
                        let mut area = detect_table_area(book, sheet, selection);
                        if area.first == area.last {
                            // 表の外を選んでいるときは、使っている範囲の全体にする。
                            let (rows, columns) = book.size(sheet);
                            area = Area {
                                first: Pos::new(1, 1),
                                last: Pos::new(rows.max(1), columns.max(1)),
                            };
                        }
                        Book::pivot_source_text(&rust_crisp_sheet_core::pivot::Source::Area {
                            sheet: name,
                            area,
                        })
                    }
                };
                let free = Pos::new(1, (book.size(sheet).1 + 2).min(MAX_COLUMNS));
                (source, free.to_string())
            });
            let Some((source, free)) = guess else {
                self.workspace.set_error("保存中のため変更できません");
                return;
            };
            self.pivots.source = None;
            self.pivots.making = Some((id, false));
            for (input, text) in
                [(&self.pivot_source_input, source), (&self.pivot_place_input, free)]
            {
                input.update(cx, |input, cx| input.set_text_silent(&text, true, window, cx));
            }
        }
        self.show_group(Group::Pivot, window, cx);
    }

    pub(crate) fn make_pivot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, here)) = self.pivots.making else { return };
        cx.notify();
        let sheet = self.workspace.doc().active_sheet;
        let source = self.pivot_source_input.read(cx).text().to_owned();
        let target = if here {
            let text = self.pivot_place_input.read(cx).text().trim().to_uppercase();
            let Some(area) = Area::parse(&text) else {
                self.workspace.set_error("置く場所は「F1」のように、セルの番地で入れてください");
                return;
            };
            Some((sheet, area.first))
        } else {
            None
        };
        let made = self.workspace.change_book(|book| {
            let source = book.read_pivot_source(&source, sheet)?;
            let setup = book.suggest_pivot(source)?;
            book.add_pivot(target, setup)
        });
        match made {
            Ok((sheet, _)) => {
                self.pivots.making = None;
                self.workspace.doc_mut().sync_sheet_views();
                let first = target.map_or(Pos::new(1, 1), |(_, at)| at);
                if let Err(error) = self.workspace.jump_to(sheet, first) {
                    self.workspace.set_error(error.to_string());
                }
                self.finish_edit_and_focus_grid(window, cx);
            }
            Err(error) => self.workspace.set_error(error),
        }
    }

    pub(crate) fn refresh_pivot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_edit(window, cx) {
            return;
        }
        cx.notify();
        self.workspace.wait_for_background();
        let Some(pivot) = self.current_pivot() else {
            self.workspace.set_info("更新するピボットテーブルのセルを選んでください");
            return;
        };
        let sheet = self.workspace.doc().active_sheet;
        let done = self.workspace.change_book(|book| book.refresh_pivot(sheet, pivot.id));
        if self.after_pivot(done, pivot.whole().first, cx) {
            self.workspace.set_info("ピボットテーブルを更新しました");
        }
    }

    fn change_pivot_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.pivot_source_input.read(cx).text().to_owned();
        let sheet = self.workspace.doc().active_sheet;
        let read = self.workspace.doc().read_book(|book| book.read_pivot_source(&text, sheet));
        let done = match read {
            Some(Ok(source)) => self.change_pivot(|setup| setup.source = source, cx),
            Some(Err(error)) => {
                self.workspace.set_error(error.to_string());
                false
            }
            None => {
                self.workspace.set_error("保存中のため変更できません");
                false
            }
        };
        if done {
            self.pivots.source = None;
            window.focus(&self.grid_focus, cx);
        }
        cx.notify();
    }

    /// 入力欄でのキー。`None` なら、この欄ではない。
    pub(crate) fn on_pivot_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let [source, place, find] =
            [&self.pivot_source_input, &self.pivot_place_input, &self.pivot_find_input]
                .map(|input| input.focus_handle(cx).is_focused(window));
        if !source && !place && !find {
            return None;
        }
        match key {
            "enter" if find => {}
            "enter" if self.pivots.making.is_some() => self.make_pivot(window, cx),
            "enter" => self.change_pivot_source(window, cx),
            "escape" => {
                if find {
                    self.pivot_find_input
                        .update(cx, |input, cx| input.set_text_silent("", false, window, cx));
                }
                self.pivots.making = None;
                self.pivots.source = None;
                window.focus(&self.grid_focus, cx);
                cx.notify();
            }
            _ => return Some(false),
        }
        Some(true)
    }

    // ---- 操作盤 ----

    pub(crate) fn pivot_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let body = div().flex().flex_col().gap(px(8.));
        let Some(pivot) = self.current_pivot() else {
            if let Some((_, here)) = self.pivots.making {
                return self.pivot_maker(here, cx);
            }
            return body
                .gap(px(4.))
                .child(
                    wide_button("pivot-start", "ピボットテーブルを作る", &theme)
                        .on_click(cx.listener(|this, _, window, cx| this.start_pivot(window, cx))),
                )
                .child(quiet("表の行を、見出しごとにまとめて集計します", theme.sub))
                .into_any_element();
        };
        let title = div()
            .child(div().truncate().text_size(px(12.5)).child(pivot.name.clone()))
            .child(div().text_size(px(12.)).text_color(theme.sub).child(pivot.whole().to_string()));
        let Some(setup) = pivot.setup.clone() else {
            return body
                .child(title)
                .child(quiet(
                    "ここでは扱えない設定があるため、見るだけです。保存しても、そのまま残ります。続きは Excel で直せます",
                    theme.sub,
                ))
                .into_any_element();
        };
        let place = self.pivot_place(&pivot);
        let known = self.pivots.known.as_ref().filter(|(of, ..)| *of == place);
        let is_now = known
            .is_some_and(|(.., revision, _)| *revision == self.workspace.doc().current_revision());
        let state = known.and_then(|(.., state)| state.as_ref().ok());
        let trouble = known.and_then(|(.., state)| state.as_ref().err()).filter(|_| is_now);
        let is_stale = is_now && state.is_some_and(|state| state.is_stale);
        // 項目の一覧は、いまの元の表のもの。調べ終わるまでは、作ったときのもの。
        let fresh = state.map(|state| &state.report).filter(|_| is_now);
        let report = fresh.or(pivot.report.as_deref());
        body.child(title)
            .children(trouble.map(|error| quiet(error.clone(), theme.danger)))
            .when(is_stale, |d| {
                d.child(quiet("元の表が、集計した後に変わっています", theme.warning))
            })
            .child(
                button("pivot-refresh", "更新", false, &theme)
                    .w_full()
                    .on_click(cx.listener(|this, _, window, cx| this.refresh_pivot(window, cx))),
            )
            .child(quiet("元の表（Enter で変える）", theme.sub))
            .child(div().flex().child(input_box(&self.pivot_source_input, &theme, cx)))
            .child(self.pivot_headers(state.map_or(&[], |state| &state.headers), &setup, cx))
            .children(
                Slot::ALL.into_iter().filter_map(|slot| self.pivot_slot(slot, &setup, report, cx)),
            )
            .child(self.pivot_totals(&setup, cx))
            .child(wide_button("pivot-remove", "ピボットテーブルを消す", &theme).on_click(
                cx.listener(|this, _, _, cx| {
                    let Some(pivot) = this.current_pivot() else { return };
                    let sheet = this.workspace.doc().active_sheet;
                    let done =
                        this.workspace.change_book(|book| book.remove_pivot(sheet, pivot.id));
                    if let Err(error) = done {
                        this.workspace.set_error(error);
                    }
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    fn pivot_maker(&self, here: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let place = |id: &'static str, label: &'static str, value: bool| {
            segment(id, label, here == value, &theme).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if let Some(making) = &mut this.pivots.making {
                        making.1 = value;
                    }
                    cx.notify();
                },
            ))
        };
        let places = [
            place("pivot-new-sheet", "新しいシート", false),
            place("pivot-this-sheet", "このシート", true),
        ];
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(quiet("元の表", theme.sub))
            .child(div().flex().child(input_box(&self.pivot_source_input, &theme, cx)))
            .child(quiet("置く場所", theme.sub))
            .child(segments("pivot-place", &theme, Some(usize::from(here)), places))
            .when(here, |d| {
                d.child(div().flex().child(input_box(&self.pivot_place_input, &theme, cx)))
            })
            .child(
                choices(2)
                    .pt(px(4.))
                    .child(button("pivot-cancel", "やめる", false, &theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.pivots.making = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        button("pivot-make", "作る", false, &theme).on_click(
                            cx.listener(|this, _, window, cx| this.make_pivot(window, cx)),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// 元の表の見出しと、それぞれの置き場所。
    fn pivot_headers(
        &self,
        headers: &[Header],
        setup: &Setup,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        if headers.is_empty() {
            return div().into_any_element();
        }
        let lines = headers.iter().take(SHOWN).flat_map(|header| {
            let parts: &[Part] = if header.is_date {
                &[Part::Whole, Part::Year, Part::Month]
            } else {
                &[Part::Whole]
            };
            parts.iter().map(move |part| (header, *part))
        });
        let lines = lines.enumerate().map(|(index, (header, part))| {
            let caption = Field::new(&header.name, part).caption();
            let slots =
                Slot::ALL.into_iter().filter(|slot| part == Part::Whole || *slot != Slot::Values);
            let chips = slots.enumerate().map(|(at, slot)| {
                let on = if slot == Slot::Values {
                    setup.values.iter().any(|value| same(&value.name, &header.name))
                } else {
                    slot.known(setup)
                        .iter()
                        .any(|field| same(&field.name, &header.name) && field.part == part)
                };
                let label = if slot == Slot::Filters { "絞込" } else { slot.name() };
                let wide = if slot == Slot::Filters { 38. } else { 26. };
                let header = header.clone();
                let told = format!("「{caption}」を「{}」に置く・外す", slot.name());
                chip(("pivot-put", index * 4 + at), label, on, &theme)
                    .aria_label(told.clone())
                    .tooltip(tip(told, theme))
                    .flex_none()
                    .w(px(wide))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pivots.open = None;
                        this.change_pivot(|setup| toggle(setup, slot, &header, part), cx);
                    }))
            });
            // 値に置けない行も、押す所をそろえる。
            let mut chips: Vec<AnyElement> = chips.map(IntoElement::into_any_element).collect();
            if part != Part::Whole {
                chips.insert(2, div().flex_none().w(px(26.)).into_any_element());
            }
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(caption))
                .children(chips)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(quiet("見出しを置く所", theme.sub))
            .child(
                div()
                    .id("pivot-headers")
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .children(lines),
            )
            .into_any_element()
    }

    /// 1つの置き場所に、いま置いてあるもの。
    fn pivot_slot(
        &self,
        slot: Slot,
        setup: &Setup,
        report: Option<&Report>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = self.theme;
        let captions: Vec<String> = if slot == Slot::Values {
            setup.captions()
        } else {
            slot.known(setup).iter().map(Field::caption).collect()
        };
        if captions.is_empty() {
            return None;
        }
        let before = match slot {
            Slot::Columns => setup.rows.len(),
            Slot::Filters => setup.rows.len() + setup.columns.len(),
            _ => 0,
        };
        let lines = captions.into_iter().enumerate().map(|(index, caption)| {
            let is_open = self.pivots.open == Some((slot, index));
            let id = slot as usize * 1000 + index;
            let inside = is_open.then(|| {
                if slot == Slot::Values {
                    self.pivot_summary(index, &setup.values, cx)
                } else {
                    let items = report.and_then(|report| report.fields.get(before + index));
                    self.pivot_items(slot, index, &slot.known(setup)[index], items, cx)
                }
            });
            let hover = theme.ink(0.05);
            let some_hidden = slot != Slot::Values && {
                let field = &slot.known(setup)[index];
                field.only.is_some() || !field.hidden.is_empty()
            };
            let head = div()
                .id(("pivot-field", id))
                .role(Role::Button)
                .aria_label(caption.clone())
                .aria_expanded(is_open)
                .flex_1()
                .min_w_0()
                .h(px(28.))
                .px(px(6.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pivots.open = (!is_open).then_some((slot, index));
                    this.pivot_find_input
                        .update(cx, |input, cx| input.set_text_silent("", false, window, cx));
                    cx.notify();
                }))
                .child(
                    icon(if is_open { glyph::DOWN } else { glyph::RIGHT }, 8.)
                        .text_color(theme.sub),
                )
                .child(div().min_w_0().truncate().text_size(px(12.5)).child(caption))
                .when(some_hidden, |d| {
                    d.child(
                        div().flex_none().text_size(px(11.5)).text_color(theme.sub).child("一部"),
                    )
                });
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(head)
                        .when(index > 0, |d| {
                            d.child(
                                icon_button(("pivot-up", id), glyph::UP, "前に出す", false, &theme)
                                    .size(px(26.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pivots.open = None;
                                        this.change_pivot(
                                            |setup| match slot {
                                                Slot::Values if index < setup.values.len() => {
                                                    setup.values.swap(index - 1, index);
                                                }
                                                _ if index < slot.fields(setup).len() => {
                                                    slot.fields(setup).swap(index - 1, index);
                                                }
                                                _ => {}
                                            },
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id(("pivot-off", id))
                                .role(Role::Button)
                                .aria_label("外す")
                                .tooltip(tip("外す", theme))
                                .flex_none()
                                .size(px(26.))
                                .rounded(px(7.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .text_color(theme.sub)
                                .hover(move |style| style.bg(hover))
                                .child(icon(glyph::CLOSE, 9.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pivots.open = None;
                                    this.change_pivot(
                                        |setup| {
                                            if slot == Slot::Values {
                                                if index < setup.values.len() {
                                                    setup.values.remove(index);
                                                }
                                            } else {
                                                let fields = slot.fields(setup);
                                                if index < fields.len() {
                                                    fields.remove(index);
                                                }
                                            }
                                        },
                                        cx,
                                    );
                                })),
                        ),
                )
                .children(inside)
        });
        let made = div()
            .flex()
            .flex_col()
            .child(quiet(slot.name(), theme.sub))
            .children(lines)
            .into_any_element();
        Some(made)
    }

    /// 値の計算の種類。
    fn pivot_summary(
        &self,
        index: usize,
        values: &[Measure],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let value = &values[index];
        let kinds = Summary::ALL.into_iter().enumerate().map(|(at, summary)| {
            chip(("pivot-summary", at), summary.name(), value.summary == summary, &theme).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.change_pivot(
                        |setup| {
                            let Some(old) = setup.values.get(index) else { return };
                            // 個数に、日付や金額の形が残らないように作り直す。
                            if old.summary != summary {
                                setup.values[index] = Measure::new(&old.name.clone(), summary);
                            }
                        },
                        cx,
                    );
                }),
            )
        });
        let unused = Summary::ALL.into_iter().find(|summary| {
            !values.iter().any(|known| same(&known.name, &value.name) && known.summary == *summary)
        });
        div()
            .pl(px(14.))
            .pb(px(4.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(choices(3).children(kinds))
            .children(unused.map(|summary| {
                link("pivot-more", "同じ見出しで、別の計算も足す", &theme)
                    .text_size(px(12.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let done = this.change_pivot(
                            |setup| {
                                let Some(old) = setup.values.get(index) else { return };
                                let name = old.name.clone();
                                setup.values.insert(index + 1, Measure::new(&name, summary));
                            },
                            cx,
                        );
                        if done {
                            this.pivots.open = Some((Slot::Values, index + 1));
                        }
                    }))
            }))
            .into_any_element()
    }

    /// 出す項目を選ぶ一覧。
    fn pivot_items(
        &self,
        slot: Slot,
        index: usize,
        field: &Field,
        items: Option<&Items>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(items) = items else {
            return quiet("項目を調べています", theme.sub);
        };
        let all: Arc<[Item]> = items.all.clone().into();
        let wanted = self.pivot_find_input.read(cx).text().trim().to_lowercase();
        let named = all.iter().map(|item| (item, item.label(items.format.as_deref())));
        let mut found = named.filter(|(_, label)| label.to_lowercase().contains(&wanted));
        let rows: Vec<_> = found
            .by_ref()
            .take(SHOWN)
            .enumerate()
            .map(|(at, (item, label))| {
                let on = field.shows(item);
                let (all, one, alone) = (all.clone(), item.clone(), item.clone());
                let others = all.clone();
                let row = check_row(("pivot-item", at), label.clone(), on, self).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.change_pivot(
                            |setup| {
                                if let Some(field) = slot.fields(setup).get_mut(index) {
                                    toggle_item(field, &all, &one);
                                }
                            },
                            cx,
                        );
                    }),
                );
                div().flex().items_center().child(row).child(
                    link(("pivot-alone", at), "だけ", &theme)
                        .aria_label(format!("「{label}」だけを出す"))
                        .px(px(4.))
                        .text_size(px(11.5))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_pivot(
                                |setup| {
                                    let Some(field) = slot.fields(setup).get_mut(index) else {
                                        return;
                                    };
                                    field.only = None;
                                    let rest = others.iter().filter(|item| **item != alone);
                                    field.hidden = rest.cloned().collect();
                                },
                                cx,
                            );
                        })),
                )
            })
            .collect();
        let more = found.count();
        let some_hidden = field.only.is_some() || !field.hidden.is_empty();
        div()
            .pl(px(14.))
            .pb(px(4.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .when(all.len() > MANY, |d| {
                d.child(div().flex().child(input_box(&self.pivot_find_input, &theme, cx)))
            })
            .when(some_hidden, |d| {
                d.child(link("pivot-all", "すべて出す", &theme).text_size(px(12.)).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.change_pivot(
                            |setup| {
                                let Some(field) = slot.fields(setup).get_mut(index) else {
                                    return;
                                };
                                field.only = None;
                                field.hidden.clear();
                            },
                            cx,
                        );
                    }),
                ))
            })
            .child(
                div()
                    .id("pivot-items")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .when(more > 0, |d| {
                        d.child(quiet(format!("ほか {more} 件。上の欄で絞れます"), theme.sub))
                    }),
            )
            .into_any_element()
    }

    fn pivot_totals(&self, setup: &Setup, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let look = |id: &'static str, label: &'static str, on: bool, set: fn(&mut Setup)| {
            chip(id, label, on, &theme).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.change_pivot(set, cx);
            }))
        };
        div()
            .flex()
            .flex_col()
            .child(quiet("小計と総計", theme.sub))
            .child(choices(3).children([
                look("pivot-subtotals", "小計", setup.subtotals, |s| s.subtotals ^= true),
                look("pivot-total-row", "下の総計", setup.total_row, |s| s.total_row ^= true),
                look("pivot-total-column", "右の総計", setup.total_column, |s| {
                    s.total_column ^= true;
                }),
            ]))
            .into_any_element()
    }
}

/// 印を付けて選ぶ1行。
fn check_row(
    id: impl Into<gpui::ElementId>,
    label: String,
    on: bool,
    root: &Root,
) -> Stateful<gpui::Div> {
    let theme = root.theme;
    let hover = theme.ink(0.05);
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex_1()
        .min_w_0()
        .h(px(26.))
        .px(px(4.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(
            div()
                .flex_none()
                .size(px(16.))
                .rounded(px(4.))
                .bg(if on { theme.accent.into() } else { theme.ink(0.08) })
                .flex()
                .items_center()
                .justify_center()
                .when(on, |d| d.child(icon(glyph::CHECK, 10.).text_color(gpui::white()))),
        )
        .child(div().min_w_0().truncate().text_size(px(12.5)).child(label))
}

#[cfg(test)]
mod tests {
    use rust_crisp_sheet_core::pivot::Source;

    use super::*;

    fn header(name: &str, is_date: bool) -> Header {
        Header { name: name.to_owned(), is_date, is_number: name == "売上" }
    }

    #[test]
    fn headers_are_put_moved_and_taken_out() {
        let mut setup = Setup::new(Source::Lost);
        let (place, date) = (header("地域", false), header("日付", true));
        toggle(&mut setup, Slot::Rows, &place, Part::Whole);
        setup.rows[0].hidden.push(Item::Text("大阪".into()));
        toggle(&mut setup, Slot::Columns, &place, Part::Whole);
        assert!(setup.rows.is_empty());
        assert_eq!(setup.columns[0].hidden.len(), 1);
        toggle(&mut setup, Slot::Columns, &place, Part::Whole);
        assert!(setup.columns.is_empty());

        toggle(&mut setup, Slot::Rows, &date, Part::Month);
        toggle(&mut setup, Slot::Rows, &date, Part::Year);
        assert_eq!(
            setup.rows.iter().map(|f| f.part).collect::<Vec<_>>(),
            [Part::Year, Part::Month]
        );
        toggle(&mut setup, Slot::Columns, &date, Part::Whole);
        assert!(setup.rows.is_empty() && setup.columns.len() == 1);

        toggle(&mut setup, Slot::Values, &header("売上", false), Part::Whole);
        toggle(&mut setup, Slot::Values, &place, Part::Whole);
        let kinds: Vec<_> = setup.values.iter().map(|value| value.summary).collect();
        assert_eq!(kinds, [Summary::Sum, Summary::Count]);
    }

    #[test]
    fn one_chosen_item_becomes_a_list_of_hidden_ones() {
        let all = ["a", "b", "c"].map(|text| Item::Text(text.into()));
        let mut field = Field::new("x", Part::Whole);
        field.only = Some(all[0].clone());
        toggle_item(&mut field, &all, &all[1]);
        assert_eq!((field.only.is_none(), field.hidden.clone()), (true, vec![all[2].clone()]));
        toggle_item(&mut field, &all, &all[0]);
        assert_eq!(field.hidden, [all[2].clone(), all[0].clone()]);
    }
}
