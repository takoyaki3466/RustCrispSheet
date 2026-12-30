//! 操作盤の「関数」（推測した数式と、目的ごとの関数の一覧）。

use gpui::{
    AnyElement, Context, Entity, Focusable as _, Role, Window, canvas, div, prelude::*, px,
};
use rust_crisp_sheet_core::breakdown::{Outcome, Part, break_down};
use rust_crisp_sheet_core::help::{self, Help, Purpose};
use rust_crisp_sheet_core::{Pos, Value, format};

use crate::grid::m5::CachedGuess;
use crate::grid::sections::{Group, Section};
use crate::grid::state::EditOrigin;
use crate::theme::Theme;
use crate::views::Root;

/// 関数の1行の高さ（すき間を含む）と、まとめて組み立てる行の数。
const ROW: f32 = 51.;
const CHUNK: usize = 8;

fn function_row(
    id: usize,
    help: &'static Help,
    theme: &Theme,
    root: &Entity<Root>,
) -> impl IntoElement + use<> {
    let (hover, root, name) = (theme.ink(0.05), root.clone(), help.name);
    div()
        .id(("fn-item", id))
        .role(Role::Button)
        .aria_label(format!("{name} {}", help.summary))
        .h(px(ROW - 2.))
        // 積み重ねると画素への丸めで少しずつずれるので、場所を直接決める。
        .absolute()
        .top(px(ROW * (id % CHUNK) as f32))
        .left(px(-6.))
        .right(px(-6.))
        .px(px(6.))
        .rounded(px(8.))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(1.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .on_click(move |_, window, cx| {
            root.update(cx, |this, cx| this.insert_function_from_panel(name, window, cx));
        })
        .child(div().min_w_0().truncate().text_size(px(12.5)).child(name))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(11.5))
                .text_color(theme.sub)
                .child(help.summary),
        )
}

/// 選んだセルの、分解した数式。数式でなければ、部品は空。
pub(crate) struct Breakdown {
    /// ブック・シート・セル・版。
    key: (u64, usize, Pos, u64),
    pub parts: Vec<Part>,
}

pub(super) fn shown_value(value: &Value) -> String {
    match value {
        Value::Empty => "空".to_owned(),
        Value::Text(text) => format!("「{}」", text.chars().take(40).collect::<String>()),
        // 計算の端数は、Excel と同じ 15 桁で丸めて見せる。
        Value::Number(number) => {
            let rounded = format!("{number:.14e}").parse().unwrap_or(*number);
            format::plain(rounded)
        }
        other => format::display(other, None),
    }
}

impl Root {
    pub(crate) fn function_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let guesses = self.workspace.guesses_for(self.workspace.active_cell());
        let mut all = Vec::with_capacity(Purpose::ALL.len() + 2);
        if self.breakdown.as_ref().is_some_and(|found| !found.parts.is_empty()) {
            all.push(self.group(Group::Breakdown, Self::breakdown_group, cx));
        }
        if !guesses.is_empty() {
            all.push(self.group(
                Group::Guessed,
                move |this, cx| Some(this.guessed_group(&guesses, cx)),
                cx,
            ));
        }
        for purpose in Purpose::ALL {
            all.push(self.group(
                Group::for_purpose(purpose),
                move |this, cx| Some(this.purpose_group(purpose, cx)),
                cx,
            ));
        }
        all
    }

    /// 「関数」を開いている間、選んだセルの数式を分解しておく。
    pub(crate) fn settle_breakdown(&mut self) {
        if self.settings.section != Some(Section::Function) {
            self.breakdown = None;
            return;
        }
        let doc = self.workspace.doc();
        let (sheet, at) = (doc.active_sheet, self.workspace.active_cell());
        let key = (doc.id, sheet, at, doc.current_revision());
        if self.breakdown.as_ref().is_some_and(|found| found.key == key) {
            return;
        }
        // 保存などで使っている間は、次に描くときに作る。
        if let Some(parts) = doc.read_book(|book| break_down(book, sheet, at)) {
            self.breakdown = Some(Breakdown { key, parts: parts.unwrap_or_default() });
        }
    }

    fn breakdown_group(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let found = self.breakdown.as_ref()?;
        let hover = theme.ink(0.05);
        let rows = found.parts.iter().enumerate().map(|(index, part)| {
            let meaning = match part.role {
                Some(role) if role == part.meaning => part.meaning.clone(),
                Some(role) => format!("{role}：{}", part.meaning),
                None => part.meaning.clone(),
            };
            let result = match &part.result {
                Outcome::One(value) => Some(shown_value(value)),
                Outcome::Many(rows, columns, _) => Some(format!("{rows} 行 × {columns} 列")),
                Outcome::Unknown => None,
            };
            let row = div()
                .id(("part", index))
                .rounded(px(6.))
                .pl(px(12. * part.depth.min(8) as f32))
                .py(px(3.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .text_size(px(12.5))
                        .child(div().flex_1().min_w_0().truncate().child(part.code.clone()))
                        .children(result.map(|result| {
                            div()
                                .flex_none()
                                .max_w(px(100.))
                                .truncate()
                                .text_color(theme.accent_text)
                                .child(result)
                        })),
                )
                .child(div().truncate().text_size(px(11.5)).text_color(theme.sub).child(meaning));
            // 参照は、押すとそのセルへ移る。
            let Some((sheet, area)) = part.area else { return row };
            row.role(Role::Button)
                .aria_label(format!("{} へ移る", part.code))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    match this.workspace.jump_to(sheet, area.first) {
                        Ok(()) => this.finish_edit_and_focus_grid(window, cx),
                        Err(error) => this.workspace.set_error(error.to_string()),
                    }
                    cx.notify();
                }))
        });
        Some(div().flex().flex_col().children(rows).into_any_element())
    }

    fn guessed_group(&self, guesses: &[CachedGuess], cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let hover = theme.ink(0.05);
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .children(guesses.iter().enumerate().map(|(i, guess)| {
                let formula = guess.formula.clone();
                let label = if guess.display.is_empty() {
                    formula.clone()
                } else {
                    format!("{formula} {}", guess.display)
                };
                div()
                    .id(("fn-guess", i))
                    .role(Role::Button)
                    .aria_label(label)
                    .h(px(30.))
                    .mx(px(-6.))
                    .px(px(6.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.insert_guessed_formula(formula.clone(), window, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .child(guess.formula.clone()),
                    )
                    .when(!guess.display.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_none()
                                .max_w(px(90.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(theme.sub)
                                .child(guess.display.clone()),
                        )
                    })
            }))
            .into_any_element()
    }

    /// 関数は500近くあるので、行をいくつかずつの塊に分け、見えている塊だけを組み立てる。
    fn purpose_group(&self, purpose: Purpose, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let all: Vec<&'static Help> = help::all().filter(|help| help.purpose == purpose).collect();
        div()
            .flex()
            .flex_col()
            .children(all.chunks(CHUNK).enumerate().map(|(chunk, helps)| {
                let (root, helps) = (cx.entity(), helps.to_vec());
                let first = purpose as usize * 1024 + chunk * CHUNK;
                let height = px(ROW * helps.len() as f32);
                canvas(
                    move |bounds, window, cx| {
                        if !window.content_mask().bounds.intersects(&bounds) {
                            return None;
                        }
                        let rows = helps
                            .iter()
                            .enumerate()
                            .map(|(i, help)| function_row(first + i, help, &theme, &root));
                        let mut rows =
                            div().relative().size_full().children(rows).into_any_element();
                        rows.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
                        Some(rows)
                    },
                    |_, rows, window, cx| {
                        if let Some(mut rows) = rows {
                            rows.paint(window, cx);
                        }
                    },
                )
                .w_full()
                .h(height)
                .flex_none()
            }))
            .into_any_element()
    }

    /// 推測した数式で、選んでいるセルの編集を始める（編集中なら入れ替える）。
    pub(crate) fn insert_guessed_formula(
        &mut self,
        formula: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace.is_editing() && self.workspace.start_edit(EditOrigin::InCell).is_none() {
            cx.notify();
            return;
        }
        let bar =
            self.workspace.editing.as_ref().is_some_and(|e| e.origin == EditOrigin::FormulaBar);
        self.workspace.suggest = None;
        let cursor = formula.len();
        self.workspace.on_input_changed(formula.clone(), false, bar);
        for input in [&self.cell_input, &self.formula_input] {
            input.update(cx, |input, cx| input.set_text_at(&formula, cursor, window, cx));
        }
        let focus = if bar {
            self.formula_input.focus_handle(cx)
        } else {
            self.cell_input.focus_handle(cx)
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    /// 操作盤の関数をクリックしたとき。編集中はカーソル位置に「名前(」、未編集は「=名前(」で編集を始める。
    pub(crate) fn insert_function_from_panel(
        &mut self,
        name: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor, bar) = if self.workspace.is_editing() {
            let bar =
                self.workspace.editing.as_ref().is_some_and(|e| e.origin == EditOrigin::FormulaBar);
            let active = if bar { &self.formula_input } else { &self.cell_input };
            let (mut text, offset) = {
                let view = active.read(cx);
                (view.text().to_owned(), view.cursor_offset())
            };
            let insert = format!("{name}(");
            let at = if offset <= text.len() && text.is_char_boundary(offset) {
                offset
            } else {
                text.len()
            };
            text.insert_str(at, &insert);
            (text, at + insert.len(), bar)
        } else {
            if self.workspace.start_edit(EditOrigin::InCell).is_none() {
                cx.notify();
                return;
            }
            let text = format!("={name}(");
            let cursor = text.len();
            (text, cursor, false)
        };
        self.workspace.suggest = None;
        self.workspace.on_input_changed(text.clone(), false, bar);
        for input in [&self.cell_input, &self.formula_input] {
            input.update(cx, |input, cx| input.set_text_at(&text, cursor, window, cx));
        }
        let focus = if bar {
            self.formula_input.focus_handle(cx)
        } else {
            self.cell_input.focus_handle(cx)
        };
        window.focus(&focus, cx);
        cx.notify();
    }
}
