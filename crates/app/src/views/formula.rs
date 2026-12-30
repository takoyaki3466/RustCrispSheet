//! 表の上の数式バーと、入れ子の数式を縦に広げて見る欄（R2）。
//! 改行と字下げは見せ方だけで、入力欄はいつも元の文字を持つ。

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, Focusable, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, Rgba, Role, ScrollHandle, Task, Window, div, point, prelude::*, px,
};
use table_editor_core::breakdown::{Shown, Told, tell};
use table_editor_core::entry::Spot;
use table_editor_core::unfold::{self, Unfolded, unfold};
use table_editor_core::{Pos, Value};

use crate::grid::state::EditOrigin;
use crate::input::{Decor, Mark};
use crate::theme::{Theme, alpha};
use crate::views::functions::shown_value;
use crate::views::{HEADER, Root};
use crate::widgets::{glyph, icon_button, input_box};

/// たたんだときの高さと、広げた欄の1行の高さ。
const HEAD: f32 = 38.;
const LINE: f32 = 24.;
/// 広げた欄の上下のすき間。
const SPACE: f32 = 6.;
const SIZE: f32 = 13.5;
const INDENT: f32 = 20.;
/// 引数の名前と、値の列の幅。
const NAMES: f32 = 96.;
const VALUES: f32 = 200.;
/// これより狭ければ、値、名前の順に省く。
const ROOM_FOR_VALUES: f32 = 620.;
const ROOM_FOR_NAMES: f32 = 380.;
/// 表のために残す高さ。
const TABLE: f32 = 190.;
/// 打つのをやめてから、値を求めるまでの時間。
const SETTLE: Duration = Duration::from_millis(180);

/// 値を求めた数式。ブック・シート・セル・版・文字。
type Key = (u64, usize, Pos, u64, String);

/// 画面に出す1行。
#[derive(Clone, Debug, PartialEq)]
struct Line {
    range: Range<usize>,
    depth: usize,
    role: Option<String>,
    part: Option<usize>,
    /// この行を含む、一番内側の部品。
    within: Option<usize>,
}

#[derive(Default)]
pub(crate) struct FormulaView {
    key: Option<(Key, u32)>,
    unfolded: Unfolded,
    lines: Vec<Line>,
    told: Option<Told>,
    /// 値を求める処理。新しくすると、前のものは止まる。
    task: Option<Task<()>>,
    cancel: Arc<AtomicBool>,
    scroll: ScrollHandle,
    /// 最後に見せたカーソルの行。
    caret: Option<usize>,
    /// 下端をつかんだときのマウスの場所と、欄の高さ。
    drag: Option<(f32, f32)>,
}

impl FormulaView {
    /// 操作を待たせないように、計算を止める。
    pub(crate) fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn is_unused(&self, line: &Line) -> bool {
        let unused = self.told.as_ref().map(|told| &told.unused);
        line.within.is_some_and(|part| unused.and_then(|all| all.get(part)) == Some(&true))
    }

    /// 値を求め終えたか。
    #[cfg(test)]
    pub(crate) fn is_told(&self) -> bool {
        self.told.as_ref().is_some_and(|told| told.shown.iter().any(|one| *one != Shown::Nothing))
    }

    #[cfg(test)]
    pub(crate) fn rows(&self, text: &str) -> Vec<(usize, String, String, bool)> {
        let row = |line: &Line| {
            let shown = self.told.as_ref().zip(line.part).map(|(told, part)| &told.shown[part]);
            (
                line.depth,
                text[line.range.clone()].to_owned(),
                shown.and_then(shown_text).map_or_else(String::new, |(text, _)| text),
                self.is_unused(line),
            )
        };
        self.lines.iter().map(row).collect()
    }
}

/// 表示の幅。半角は1、全角は2。
fn cells(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() || matches!(c, '｡'..='ﾟ') { 1 } else { 2 }).sum()
}

/// 1行に収まらない所で分ける。後ろの方に空白があれば、そこで分ける。
fn wrapped(text: &str, range: Range<usize>, limit: usize) -> Vec<Range<usize>> {
    let limit = limit.max(4);
    let mut out = Vec::new();
    let mut start = range.start;
    // 残りの幅は、初めに1回だけ数え、分けた分を引いていく。
    let mut rest = cells(&text[range.clone()]);
    while rest > limit {
        let mut used = 0;
        let mut end = start;
        let mut space = None;
        for part in
            unicode_segmentation::UnicodeSegmentation::graphemes(&text[start..range.end], true)
        {
            used += cells(part);
            if used > limit && end > start {
                break;
            }
            end += part.len();
            if part == " " && used > limit / 2 {
                space = Some(end);
            }
        }
        let end = space.unwrap_or(end);
        out.push(start..end);
        rest -= cells(&text[start..end]);
        start = end;
    }
    out.push(start..range.end);
    out
}

/// 数式か文章を、見せる行に分ける。`limit` は、字下げのない行に入る半角の数。
fn lines_of(text: &str, limit: usize) -> (Unfolded, Vec<Line>) {
    let step = (INDENT / (SIZE / 2.)).ceil() as usize;
    let room = |depth: usize| limit.saturating_sub(depth * step).max(8);
    if !text.starts_with('=') {
        let mut lines = Vec::new();
        let mut at = 0;
        for line in text.split('\n') {
            let length = line.strip_suffix('\r').unwrap_or(line).len();
            lines.extend(wrapped(text, at..at + length, limit).into_iter().map(|range| Line {
                range,
                depth: 0,
                role: None,
                part: None,
                within: None,
            }));
            at += line.len() + 1;
        }
        return (Unfolded::default(), lines);
    }
    let unfolded = unfold(text, |part, depth| cells(part) <= room(depth));
    let mut lines = Vec::new();
    for row in &unfolded.rows {
        let within = unfolded.parts.iter().rposition(|part| {
            part.range.start <= row.range.start
                && row.range.end > part.range.start
                && row.range.start < part.range.end
        });
        let pieces = wrapped(text, row.range.clone(), room(row.depth));
        for (index, range) in pieces.into_iter().enumerate() {
            let first = index == 0;
            lines.push(Line {
                range,
                depth: row.depth,
                role: row.role.clone().filter(|_| first),
                part: row.part.filter(|_| first),
                within,
            });
        }
    }
    (unfolded, lines)
}

/// 値の列に出す文と、弱い色にするか。
fn shown_text(shown: &Shown) -> Option<(String, bool)> {
    Some(match shown {
        Shown::Nothing => return None,
        Shown::Value(value) => (shown_value(value), *value == Value::Bool(false)),
        Shown::Size(rows, columns) => (format!("{rows} 行 × {columns} 列"), false),
        Shown::Compared(left, sign, right, yes) => {
            let answer = if *yes { "はい" } else { "いいえ" };
            let text = format!("{} {sign} {} → {answer}", shown_value(left), shown_value(right));
            (text, !yes)
        }
        Shown::Used => ("使われた値".to_owned(), false),
    })
}

impl Root {
    /// 広げた欄に使える幅。
    fn formula_room(&self, window: &Window) -> f32 {
        window.viewport_size().width.as_f32() - self.table_left() - super::EDGE - 26.
    }

    /// 広げた欄の、字下げのない行に入る半角の数。
    fn formula_limit(&self, window: &Window) -> u32 {
        let room = self.formula_room(window);
        let names = if room >= ROOM_FOR_NAMES { NAMES } else { 0. };
        let values = if room >= ROOM_FOR_VALUES { VALUES } else { 0. };
        ((room - names - values - 8.) / (SIZE / 2.)).max(8.) as u32
    }

    /// 広げる・たたむ。
    pub(crate) fn toggle_formula(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.formula_open = !self.settings.formula_open;
        self.formula.caret = None;
        // 打っている途中で広げたら、広げた欄で続ける。
        if self.settings.formula_open
            && !self.workspace.writing
            && !self.is_any_editor_composing(cx)
            && let Some(edit) = &mut self.workspace.editing
            && edit.origin != EditOrigin::FormulaBar
        {
            edit.origin = EditOrigin::FormulaBar;
            let text = edit.text.clone();
            let held = self.cell_input.read(cx).selected_range();
            self.show_formula(&text, held, window, cx);
        }
        self.remember_view(cx);
        cx.notify();
    }

    /// 広げた欄で打っている間の上下。受け取ったら `true`。
    pub(crate) fn move_between_rows(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let in_bar = self.formula_input.focus_handle(cx).is_focused(window);
        if !in_bar || !self.settings.formula_open || !matches!(key, "up" | "down") {
            return false;
        }
        self.formula_input.update(cx, |input, cx| {
            input.move_vertically(key == "down", shift, window, cx);
        });
        cx.notify();
        true
    }

    // ---- 描く前の用意 ----

    /// 数式の色分けと行の分け方を、2つの入力欄に渡す。`over` は、マウスを重ねた参照。
    pub(crate) fn dress_inputs(
        &mut self,
        spots: &[Spot],
        over: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.settings.formula_open;
        self.refresh_formula(window, cx);
        let theme = self.theme;
        let text = self.formula_input.read(cx).text().to_owned();
        let marks = if text.starts_with('=') {
            formula_marks(&text, spots, over, &theme)
        } else {
            Vec::new()
        };
        let plain = Rc::new(Decor { text: text.clone(), rows: Vec::new(), marks });
        self.cell_input.update(cx, |input, _| input.set_decor(plain.clone()));
        let decor = if open { Rc::new(self.unfolded_decor(&plain, &text, cx)) } else { plain };
        self.formula_input.update(cx, |input, _| {
            input.set_multiline(open);
            input.set_decor(decor);
        });
        if open {
            self.follow_formula_caret(window, cx);
        }
    }

    fn unfolded_decor(&self, plain: &Decor, text: &str, cx: &Context<Self>) -> Decor {
        let theme = self.theme;
        let view = &self.formula;
        let rows = match text {
            "" => Vec::new(),
            _ => {
                let row = |line: &Line| (line.range.clone(), line.depth as f32 * INDENT);
                view.lines.iter().map(row).collect()
            }
        };
        let mut marks = Vec::new();
        for line in view.lines.iter().filter(|line| view.is_unused(line)) {
            marks.push(mark(line.range.clone(), Some(theme.sub)));
        }
        // 使われなかった枝では、関数の名前を太くしない。
        let faded = marks.clone();
        marks.extend(plain.marks.iter().cloned().map(|mut one| {
            one.bold &= !faded.iter().any(|line| line.range.contains(&one.range.start));
            one
        }));
        let input = self.formula_input.read(cx);
        if self.workspace.is_editing()
            && text.starts_with('=')
            && let Some(pair) = unfold::pair(text, input.cursor_offset())
        {
            let back: Rgba = alpha(theme.accent, 0.24).into();
            marks.extend(pair.map(|at| Mark {
                bold: true,
                back: Some(back),
                ..mark(at..at + 1, None)
            }));
        }
        Decor { text: text.to_owned(), rows, marks }
    }

    /// 数式か幅が変わっていれば、行を分け直し、値を裏で求める。
    fn refresh_formula(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.settings.formula_open {
            if self.formula.key.is_some() {
                self.formula.stop();
                self.formula = FormulaView::default();
            }
            return;
        }
        let text = self.formula_input.read(cx).text().to_owned();
        let doc = self.workspace.doc();
        let (sheet, cell) = match &self.workspace.editing {
            Some(edit) => (edit.sheet, edit.cell),
            None => (doc.active_sheet, self.workspace.active_cell()),
        };
        let limit = self.formula_limit(window);
        let key = ((doc.id, sheet, cell, doc.current_revision(), text), limit);
        if self.formula.key.as_ref() == Some(&key) {
            return;
        }
        let shared = doc.shared_file();
        let view = &mut self.formula;
        view.stop();
        let same_cell = view
            .key
            .as_ref()
            .is_some_and(|((id, on, at, ..), _)| (*id, *on, *at) == (doc.id, sheet, cell));
        if !same_cell {
            view.caret = None;
            view.scroll.set_offset(point(px(0.), px(0.)));
        }
        let (unfolded, lines) = lines_of(&key.0.4, limit as usize);
        // 値は求め直すまで出さない。薄くした枝は、形が同じならちらつかないように残す。
        view.told = view
            .told
            .take()
            .filter(|told| same_cell && told.unused.len() == unfolded.parts.len())
            .map(|told| Told { shown: vec![Shown::Nothing; told.shown.len()], ..told });
        (view.unfolded, view.lines) = (unfolded, lines);
        view.key = Some(key.clone());
        view.task = None;
        if !key.0.4.starts_with('=') {
            view.told = None;
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        view.cancel = cancel.clone();
        let (unfolded, text) = (view.unfolded.clone(), key.0.4.clone());
        view.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let told = cx
                .background_executor()
                .spawn(async move {
                    let guard = shared.lock().ok()?;
                    let stop = || cancel.load(Ordering::Relaxed);
                    // 途中でやめたときは外側の `None`、読めない数式は内側の `None`。
                    let told = tell(&guard.book, sheet, cell, &text, &unfolded, stop);
                    (!stop()).then_some(told)
                })
                .await;
            let _ = this.update(cx, |root, cx| {
                if root.formula.key.as_ref() != Some(&key) {
                    return;
                }
                match told {
                    Some(told) => root.formula.told = told,
                    // 操作に譲って止めたので、次に描くときに始め直す。
                    None => root.formula.key = None,
                }
                cx.notify();
            });
        }));
    }

    /// カーソルの行が変わったら、見える所まで動かす。
    fn follow_formula_caret(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.workspace.is_editing() {
            self.formula.caret = None;
            return;
        }
        let line = self.formula_input.read(cx).caret_line(window);
        if self.formula.caret == Some(line) {
            return;
        }
        let scroll = &self.formula.scroll;
        let height = scroll.bounds().size.height.as_f32();
        if height < LINE {
            // 開いた直後は、まだ高さが決まっていない。
            window.on_next_frame(|window, _| window.refresh());
            return;
        }
        self.formula.caret = Some(line);
        let (top, shown) = (SPACE + line as f32 * LINE, -scroll.offset().y.as_f32());
        if top < shown {
            scroll.set_offset(point(px(0.), px(SPACE - top)));
        } else if top + LINE > shown + height {
            scroll.set_offset(point(px(0.), px(height - top - LINE - SPACE)));
        }
    }

    // ---- 描く ----

    /// 広げた欄の、行を並べる部分の高さ。
    fn formula_height(&self, window: &Window) -> f32 {
        let full = window.viewport_size().height.as_f32();
        let count = self.formula.lines.len().max(1) as f32;
        let most = (full - HEADER - HEAD - TABLE).max(LINE + SPACE * 2.);
        match self.settings.formula_height {
            Some(height) => f32::from(height),
            None => (count * LINE + SPACE * 2.).min(full / 2. - HEAD),
        }
        .clamp(LINE + SPACE * 2., most)
    }

    pub(crate) fn formula_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let open = self.settings.formula_open;
        let editing = self.workspace.editing.as_ref();
        let addr = editing.map_or_else(
            || self.workspace.selection_area().to_string(),
            |edit| edit.cell.to_string(),
        );
        let (glyph, label) = if open {
            (glyph::UP, "数式の欄をたたむ（Ctrl+Shift+U）")
        } else {
            (glyph::DOWN, "数式の欄を広げる（Ctrl+Shift+U）")
        };
        let is_formula = self.formula_input.read(cx).text().starts_with('=');
        let head = div()
            .h(px(HEAD - 2.))
            .pl(px(8.))
            .pr(px(4.))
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
            .child(if open {
                let name = if is_formula { "数式" } else { "内容" };
                div().flex_1().min_w_0().text_color(theme.sub).child(name)
            } else {
                self.formula_field(cx).child(
                    input_box(&self.formula_input, &theme, cx)
                        .h(px(28.))
                        .bg(gpui::transparent_black()),
                )
            })
            .when(self.own_reference, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.warning)
                        .child("自分のセルを含みます"),
                )
            })
            .child(
                icon_button("formula-toggle", glyph, label, open, &theme)
                    .size(px(28.))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_formula(window, cx))),
            );
        div()
            .relative()
            .rounded(px(10.))
            .bg(theme.card)
            .border_1()
            .border_color(theme.line)
            .flex()
            .flex_col()
            .flex_none()
            .child(head)
            .when(open, |d| {
                d.child(div().mx(px(8.)).h(px(1.)).flex_none().bg(theme.line))
                    .child(self.formula_rows(window, cx))
                    .child(self.formula_edge(cx))
            })
    }

    /// 数式の入力欄を入れる場所。押すと、数式バーで打ち始める。
    fn formula_field(&self, cx: &mut Context<Self>) -> Div {
        div().flex_1().min_w_0().font_family("BIZ UDGothic").on_mouse_down(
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
    }

    fn formula_rows(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let view = &self.formula;
        let height = self.formula_height(window);
        let room = self.formula_room(window);
        let names = if room >= ROOM_FOR_NAMES { NAMES } else { 0. };
        let values = if room >= ROOM_FOR_VALUES { VALUES } else { 0. };
        // 見えている行の分だけ、名前と値を組み立てる。
        let first = (-view.scroll.offset().y.as_f32() / LINE).floor().max(0.) as usize;
        let shown = first.saturating_sub(4)..first + (height / LINE).ceil() as usize + 6;
        let top = |line: usize| px(SPACE + line as f32 * LINE);
        let caret =
            self.workspace.is_editing().then(|| self.formula_input.read(cx).caret_line(window));

        let mut layers: Vec<AnyElement> = Vec::new();
        let content = SPACE * 2. + view.lines.len().max(1) as f32 * LINE;
        for (index, line) in view.lines.iter().enumerate().take(shown.end).skip(shown.start) {
            let faded = view.is_unused(line);
            if caret == Some(index) {
                let band = div().absolute().top(top(index)).left_0().right_0().h(px(LINE));
                layers.push(band.rounded(px(6.)).bg(theme.ink(0.05)).into_any_element());
            }
            for depth in 0..line.depth {
                let x = names + depth as f32 * INDENT + 3.;
                let guide = div().absolute().left(px(x)).top(top(index)).w(px(1.)).h(px(LINE));
                layers.push(guide.bg(theme.ink(0.14)).into_any_element());
            }
            let label = |text: String, color: Rgba| {
                div()
                    .absolute()
                    .top(top(index))
                    .h(px(LINE))
                    .line_height(px(LINE))
                    .text_size(px(12.))
                    .text_color(color)
                    .truncate()
                    .child(text)
            };
            if let Some(role) = line.role.clone().filter(|_| names > 0.) {
                let color = if faded { theme.sub } else { theme.text };
                let name = label(role, color).left(px(6.)).w(px(names - 12.));
                layers.push(name.into_any_element());
            }
            let value = view.told.as_ref().zip(line.part).and_then(|(told, part)| {
                shown_text(told.shown.get(part)?).filter(|_| values > 0. && !faded)
            });
            if let Some((text, weak)) = value {
                let color = if weak { theme.sub } else { theme.accent_text };
                let value = label(text, color).right(px(6.)).w(px(values - 12.)).text_right();
                layers.push(value.into_any_element());
            }
        }
        self.formula_input.update(cx, |input, _| input.set_colors(theme.sub, theme.accent));
        div()
            .id("formula-rows")
            .role(Role::Group)
            .aria_label("広げた数式")
            .mx(px(6.))
            .h(px(height))
            .flex_none()
            .overflow_y_scroll()
            .track_scroll(&view.scroll)
            .child(
                div().relative().w_full().h(px(content)).children(layers).child(
                    self.formula_field(cx)
                        .absolute()
                        .top(px(SPACE))
                        .left(px(names))
                        .right(px(values))
                        .text_size(px(SIZE))
                        .line_height(px(LINE))
                        .font_weight(FontWeight::NORMAL)
                        .child(self.formula_input.clone()),
                ),
            )
            .into_any_element()
    }

    /// 高さを変える下端。
    fn formula_edge(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let held = self.formula.drag.is_some();
        div()
            .id("formula-edge")
            .role(Role::Splitter)
            .aria_label("数式の欄の高さ")
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(-4.))
            .h(px(9.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_ns_resize()
            .child(div().w(px(36.)).h(px(3.)).rounded_full().bg(theme.ink(if held {
                0.4
            } else {
                0.18
            })))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // 打っている欄から、入力先を移さない。
                    window.prevent_default();
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        this.settings.formula_height = None;
                        this.formula.drag = None;
                        this.remember_view(cx);
                    } else {
                        let height = this.formula_height(window);
                        this.formula.drag = Some((event.position.y.as_f32(), height));
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// 下端をつかんでいる間、マウスに合わせて高さを変える。
    pub(crate) fn drag_formula_edge(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((from, height)) = self.formula.drag else { return };
        if event.dragging() {
            let moved: Pixels = event.position.y;
            let wanted = (height + moved.as_f32() - from).clamp(LINE + SPACE * 2., 4000.);
            self.settings.formula_height = Some(wanted as u16);
            // 窓に入る高さで覚える。
            self.settings.formula_height = Some(self.formula_height(window) as u16);
        } else {
            self.formula.drag = None;
        }
        self.remember_view(cx);
        cx.notify();
    }

    pub(crate) fn drop_formula_edge(&mut self, cx: &mut Context<Self>) {
        if self.formula.drag.take().is_some() {
            cx.notify();
        }
    }
}

fn mark(range: Range<usize>, color: Option<Rgba>) -> Mark {
    Mark { range, color, bold: false, back: None, id: None }
}

fn formula_marks(text: &str, spots: &[Spot], over: Option<usize>, theme: &Theme) -> Vec<Mark> {
    let names =
        unfold::names(text).into_iter().map(|range| Mark { bold: true, ..mark(range, None) });
    let refs = spots.iter().enumerate().map(|(index, spot)| {
        let color = theme.refs[spot.color % theme.refs.len()];
        Mark {
            back: (over == Some(index)).then(|| alpha(color, 0.16).into()),
            id: Some(index),
            ..mark(spot.range.clone(), Some(color))
        }
    });
    names.chain(refs).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(text: &str, lines: &[Line]) -> String {
        let mut out = String::new();
        let mut at = 0;
        for line in lines {
            // すき間は、元からある改行だけ。
            assert!(text[at..line.range.start].chars().all(|c| matches!(c, '\r' | '\n')));
            out.push_str(&text[at..line.range.end]);
            at = line.range.end;
        }
        out + &text[at..]
    }

    #[test]
    fn lines_join_back_to_the_text() {
        let long = format!("=IF(A1>0,\"{}\",SUM(B1:B9))", "長い文字 ".repeat(40));
        for text in [
            "=IF(SUM(B2:B6)>10000,IF(COUNT(C2:C6)=5,\"達成\",\"不足\"),\"未達\")",
            "=IF(A1,\r\n  SUM(B1),\n\n 3)",
            "=IF(SUM(A1,",
            "長い 文章\nと 改行",
            &long,
        ] {
            for limit in [4, 12, 40, 200] {
                let (_, lines) = lines_of(text, limit);
                assert_eq!(joined(text, &lines), text, "{limit}");
                if limit >= 40 {
                    assert!(lines.iter().all(|line| cells(&text[line.range.clone()]) <= limit));
                }
            }
        }
    }

    #[test]
    fn text_breaks_at_a_space() {
        let text = "abcd efgh ijkl";
        let parts: Vec<_> =
            wrapped(text, 0..text.len(), 11).into_iter().map(|range| &text[range]).collect();
        assert_eq!(parts, ["abcd efgh ", "ijkl"]);
        assert_eq!(wrapped("", 0..0, 10).len(), 1);
    }
}
