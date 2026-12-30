//! 1行と複数行の入力欄。日本語の変換中の文字も扱う。
//! GPUI（Apache-2.0）の examples/input.rs をもとに、この画面に要る部分だけを残した。

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font,
    FontWeight, GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, Rgba, ShapedLine, SharedString, Style, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative,
    size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::grid::wrap::wrap_with_font;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Top,
        Bottom,
        Paste,
        Cut,
        Copy,
        Enter,
        ShiftEnter,
        Escape,
        Next,
        Previous
    ]
);

const CONTEXT: &str = "TextInput";

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("delete", Delete, context),
        KeyBinding::new("left", Left, context),
        KeyBinding::new("right", Right, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("shift-left", SelectLeft, context),
        KeyBinding::new("shift-right", SelectRight, context),
        KeyBinding::new("shift-up", SelectUp, context),
        KeyBinding::new("shift-down", SelectDown, context),
        KeyBinding::new("ctrl-a", SelectAll, context),
        KeyBinding::new("home", Home, context),
        KeyBinding::new("end", End, context),
        KeyBinding::new("shift-home", SelectHome, context),
        KeyBinding::new("shift-end", SelectEnd, context),
        KeyBinding::new("ctrl-home", Top, context),
        KeyBinding::new("ctrl-end", Bottom, context),
        KeyBinding::new("enter", Enter, context),
        KeyBinding::new("shift-enter", ShiftEnter, context),
        KeyBinding::new("escape", Escape, context),
        KeyBinding::new("tab", Next, context),
        KeyBinding::new("shift-tab", Previous, context),
        KeyBinding::new("ctrl-v", Paste, context),
        KeyBinding::new("ctrl-c", Copy, context),
        KeyBinding::new("ctrl-x", Cut, context),
    ]);
}

/// 内容が変わったときに送る。
pub struct Changed;

/// 文字の一部の見せ方。重なったときは、後のものを上に重ねる。
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub color: Option<Rgba>,
    pub bold: bool,
    pub back: Option<Rgba>,
    /// マウスを重ねたことを知らせる印。
    pub id: Option<usize>,
}

/// 表示だけの行の分け方と、文字の見せ方。`text` が今の内容と同じ間だけ使う。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decor {
    pub text: String,
    /// 行の範囲と、字下げの幅。空なら、ふつうに折り返す。
    pub rows: Vec<(Range<usize>, f32)>,
    pub marks: Vec<Mark>,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    multiline: bool,
    content: SharedString,
    placeholder: SharedString,
    placeholder_color: Rgba,
    accent: Rgba,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Vec<(Range<usize>, ShapedLine)>,
    last_content: SharedString,
    last_bounds: Option<Bounds<Pixels>>,
    last_line_height: Pixels,
    last_font: Option<(Font, f32)>,
    preferred_x: Option<Pixels>,
    is_selecting: bool,
    decor: Rc<Decor>,
    /// 最後に描いた行の字下げ。
    last_indents: Vec<Pixels>,
    /// 行の境目にあるカーソルを、次の行の頭ではなく、前の行の終わりに見せる。
    at_row_end: bool,
    /// マウスを重ねている印。
    hovered: Option<usize>,
}

impl EventEmitter<Changed> for TextInput {}

impl TextInput {
    pub fn new(placeholder: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            multiline: false,
            content: "".into(),
            placeholder: placeholder.into(),
            placeholder_color: Rgba::default(),
            accent: Rgba::default(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: Vec::new(),
            last_content: "".into(),
            last_bounds: None,
            last_line_height: px(0.),
            last_font: None,
            preferred_x: None,
            is_selecting: false,
            decor: Rc::default(),
            last_indents: Vec::new(),
            at_row_end: false,
            hovered: None,
        }
    }

    /// 複数行で折り返す入力欄にする。
    pub fn multiline(mut self) -> Self {
        self.multiline = true;
        self
    }

    pub fn set_multiline(&mut self, on: bool) {
        self.multiline = on;
    }

    /// 表示だけの行の分け方と、文字の見せ方を決める。
    pub fn set_decor(&mut self, decor: Rc<Decor>) {
        self.decor = decor;
    }

    fn decor(&self) -> Option<&Decor> {
        Some(&*self.decor).filter(|decor| decor.text == *self.content)
    }

    fn rows(&self) -> Option<&[(Range<usize>, f32)]> {
        self.decor().map(|decor| decor.rows.as_slice()).filter(|rows| !rows.is_empty())
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.selected_range.clone()
    }

    /// マウスを重ねている印（`Mark::id`）。
    pub fn hovered(&self) -> Option<usize> {
        self.hovered
    }

    /// 文字を変えずに、`range` を選ぶ。
    pub fn select_range(&mut self, range: Range<usize>, window: &Window, cx: &mut Context<Self>) {
        if self.content.get(range.clone()).is_some() {
            self.move_to(range.start, window, cx);
            self.select_to(range.end, window, cx);
        }
    }

    fn indent(&self, line: usize) -> Pixels {
        self.last_indents.get(line).copied().unwrap_or_default()
    }

    /// カーソルのある行と、その行の中の場所。
    fn cursor_place(&self, ranges: &[Range<usize>]) -> (usize, usize) {
        let (line, column) = line_and_column(ranges, self.cursor_offset());
        match line.checked_sub(1).map(|before| (before, &ranges[before])) {
            Some((before, range))
                if self.at_row_end && column == 0 && range.end == self.cursor_offset() =>
            {
                (before, range.len())
            }
            _ => (line, column),
        }
    }

    /// 最後に描いたときの見えている行数（まだ描いていなければ1）。
    pub fn line_count(&self) -> usize {
        self.last_layout.len().max(1)
    }

    /// カーソルのある、見えている行（0から）。打った直後は、最後に描いた幅と書体で折り直す。
    pub fn caret_line(&self, window: &Window) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let ranges: Vec<Range<usize>> = if let Some(rows) = self.rows() {
            rows.iter().map(|(range, _)| range.clone()).collect()
        } else if self.layout_is_current() {
            self.last_layout.iter().map(|(range, _)| range.clone()).collect()
        } else if let (Some(bounds), Some((font, size))) = (self.last_bounds, &self.last_font) {
            wrap_with_font(&self.content, bounds.size.width.as_f32(), font, *size, window)
        } else {
            newline_ranges(&self.content)
        };
        self.cursor_place(&ranges).0
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// 日本語入力の変換中か。
    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    pub fn set_colors(&mut self, placeholder: Rgba, accent: Rgba) {
        self.placeholder_color = placeholder;
        self.accent = accent;
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.marked_range = None;
        self.replace_text_in_range(None, text, window, cx);
    }

    /// `Changed` を送らずに内容を差し替える（選択セルの同期や編集開始に使う）。
    pub fn set_text_silent(
        &mut self,
        text: &str,
        cursor_at_end: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.content = text.to_owned().into();
        self.marked_range = None;
        let end = self.content.len();
        self.selected_range = if cursor_at_end { end..end } else { 0..end };
        self.selection_reversed = false;
        self.preferred_x = None;
        self.at_row_end = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    /// `Changed` を送らずに内容を差し替え、カーソルを `cursor` に置く。
    pub fn set_text_at(
        &mut self,
        text: &str,
        cursor: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.set_text_silent(text, true, window, cx);
        if self.content.is_char_boundary(cursor) {
            self.move_to(cursor, window, cx);
        }
    }

    /// `Changed` を送らずに空にする。
    pub fn clear_silent(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.set_text_silent("", true, window, cx);
    }

    /// 選んだ範囲を改行に置き換えて `Changed` を送る。変換中は何もしない。
    pub fn insert_newline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        self.replace_text_in_range(None, "\n", window, cx);
    }

    /// 見えている行（折り返しも含む）で1行上下へ動く。
    /// 端の行で外へ向かうときは先頭または末尾へ動かして false、行を移れたら true。
    pub fn move_vertically(
        &mut self,
        down: bool,
        select: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_composing() {
            return true;
        }
        let offset = self.cursor_offset();
        let mut row_end = false;
        let (to, moved, remembered_x) = if self.layout_is_current() && !self.content.is_empty() {
            let ranges: Vec<Range<usize>> =
                self.last_layout.iter().map(|(range, _)| range.clone()).collect();
            let (line, col) = self.cursor_place(&ranges);
            let target_x = self
                .preferred_x
                .unwrap_or_else(|| self.indent(line) + self.last_layout[line].1.x_for_index(col));
            let from = if self.at_row_end { ranges[line].start } else { offset };
            let (mut to, moved) = vertical_move(
                &self.content,
                &ranges,
                from,
                down,
                target_x.as_f32(),
                |target, x| {
                    self.last_layout[target].1.closest_index_for_x(px(x) - self.indent(target))
                },
            );
            // 分けて見せる行では、行の終わりより右から来たカーソルを、行の終わりに置く。
            if moved && self.rows().is_some() {
                let target = if down { line + 1 } else { line - 1 };
                let shaped = &self.last_layout[target].1;
                if target_x >= self.indent(target) + shaped.width {
                    to = ranges[target].end;
                    row_end = true;
                }
            }
            (to, moved, moved.then_some(target_x))
        } else {
            let ranges = newline_ranges(&self.content);
            let (line, col) = line_and_column(&ranges, offset);
            let target_col =
                self.content[ranges[line].start..ranges[line].start + col].graphemes(true).count();
            let (to, moved) = vertical_move(
                &self.content,
                &ranges,
                offset,
                down,
                target_col as f32,
                |target, x| nth_grapheme_offset(&self.content[ranges[target].clone()], x as usize),
            );
            (to, moved, None)
        };
        if select {
            self.select_to(to, window, cx);
        } else {
            self.move_to(to, window, cx);
        }
        self.preferred_x = remembered_x;
        self.at_row_end = row_end;
        moved
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let to = if self.selected_range.is_empty() {
            self.previous_boundary(self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let to = if self.selected_range.is_empty() {
            self.next_boundary(self.selected_range.end)
        } else {
            self.selected_range.end
        };
        self.move_to(to, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.move_vertically(false, false, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.move_vertically(true, false, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.move_vertically(false, true, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.move_vertically(true, true, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.select_whole(window, cx);
    }

    pub fn select_whole(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let to = if self.multiline { self.line_edge(false) } else { 0 };
        self.move_to(to, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let to = if self.multiline { self.line_edge(true) } else { self.content.len() };
        self.move_to(to, window, cx);
        self.at_row_end = true;
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let to = if self.multiline { self.line_edge(false) } else { 0 };
        self.select_to(to, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let to = if self.multiline { self.line_edge(true) } else { self.content.len() };
        self.select_to(to, window, cx);
        self.at_row_end = true;
    }

    fn top(&mut self, _: &Top, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        if self.is_composing() {
            return;
        }
        self.move_to(0, window, cx);
    }

    fn bottom(&mut self, _: &Bottom, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        if self.is_composing() {
            return;
        }
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = normalize_paste(&text, self.multiline);
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            let text = self.content[self.selected_range.clone()].to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            self.copy(&Copy, window, cx);
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        let (offset, row_end) = self.index_for_position(event.position);
        if event.modifiers.shift {
            self.select_to(offset, window, cx);
        } else {
            self.move_to(offset, window, cx);
        }
        self.at_row_end = row_end;
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let (offset, row_end) = self.index_for_position(event.position);
            self.select_to(offset, window, cx);
            self.at_row_end = row_end;
            return;
        }
        let inside = self.last_bounds.is_some_and(|bounds| bounds.contains(&event.position));
        let hovered = self.decor().filter(|_| inside).and_then(|decor| {
            if decor.marks.iter().all(|mark| mark.id.is_none()) {
                return None;
            }
            let (offset, _) = self.index_for_position(event.position);
            decor
                .marks
                .iter()
                .find(|mark| mark.range.start <= offset && offset <= mark.range.end)
                .and_then(|mark| mark.id)
        });
        self.set_hovered(hovered, cx);
    }

    fn set_hovered(&mut self, hovered: Option<usize>, cx: &mut Context<Self>) {
        if self.hovered != hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.preferred_x = None;
        self.at_row_end = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    fn layout_is_current(&self) -> bool {
        !self.last_layout.is_empty() && self.last_content == self.content
    }

    fn line_for_y(&self, y: Pixels) -> usize {
        if self.last_layout.len() <= 1 || self.last_line_height <= px(0.) {
            return 0;
        }
        let index = (y.as_f32() / self.last_line_height.as_f32()).floor().max(0.) as usize;
        index.min(self.last_layout.len() - 1)
    }

    fn line_edge(&self, to_end: bool) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let ranges: Vec<Range<usize>> = if self.layout_is_current() {
            self.last_layout.iter().map(|(range, _)| range.clone()).collect()
        } else {
            newline_ranges(&self.content)
        };
        let (line, _) = self.cursor_place(&ranges);
        if to_end { ranges[line].end } else { ranges[line].start }
    }

    /// 押した所の文字の場所と、行の終わりより右か。
    fn index_for_position(&self, position: Point<Pixels>) -> (usize, bool) {
        if self.content.is_empty() || !self.layout_is_current() {
            return (0, false);
        }
        let Some(bounds) = self.last_bounds.as_ref() else {
            return (0, false);
        };
        let line_index = self.line_for_y(position.y - bounds.top());
        let (range, line) = &self.last_layout[line_index];
        let x = position.x - bounds.left() - self.indent(line_index);
        let local = line.closest_index_for_x(x).min(range.len());
        let snapped = snap_grapheme(&self.content[range.clone()], local);
        ((range.start + snapped).min(self.content.len()), snapped == range.len())
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.preferred_x = None;
        self.at_row_end = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut units = 0;
        for (index, ch) in self.content.char_indices() {
            if units >= offset {
                return index;
            }
            units += ch.len_utf16();
        }
        self.content.len()
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content
            .char_indices()
            .take_while(|(i, _)| *i < offset)
            .map(|(_, c)| c.len_utf16())
            .sum()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(index, _)| (index < offset).then_some(index))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(index, _)| (index > offset).then_some(index))
            .unwrap_or(self.content.len())
    }

    /// 置き換えて、入った範囲を返す。
    fn replace(&mut self, range_utf16: Option<Range<usize>>, text: &str) -> Range<usize> {
        let range = range_utf16
            .map(|range| self.range_from_utf16(&range))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content =
            [&self.content[..range.start], text, &self.content[range.end..]].concat().into();
        self.preferred_x = None;
        // 行を分けて見せる間は、打った文字のすぐ後ろにカーソルを残す。
        self.at_row_end = !text.is_empty() && !self.decor.rows.is_empty();
        range.start..range.start + text.len()
    }

    fn line_bounds_for_range(
        &self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
    ) -> Vec<Bounds<Pixels>> {
        let range = range.start.min(range.end)..range.start.max(range.end);
        let ranges: Vec<Range<usize>> =
            self.last_layout.iter().map(|(range, _)| range.clone()).collect();
        let (start_line, start_col) = line_and_column(&ranges, range.start);
        let (mut end_line, mut end_col) = line_and_column(&ranges, range.end);
        // 空でない範囲が折り返し行の末尾で終わるときは、前の行の末尾までに収める。
        if range.start < range.end
            && end_col == 0
            && end_line > start_line
            && ranges[end_line - 1].end == ranges[end_line].start
        {
            end_line -= 1;
            end_col = ranges[end_line].len();
        }
        let height = if self.multiline && self.last_line_height > px(0.) {
            self.last_line_height
        } else {
            bounds.size.height
        };
        (start_line..=end_line)
            .map(|line| {
                let (line_range, shaped) = &self.last_layout[line];
                let from = if line == start_line { start_col } else { 0 };
                let to = if line == end_line { end_col } else { line_range.len() };
                let top = bounds.top() + height * line;
                let left = bounds.left() + self.indent(line);
                Bounds::from_corners(
                    point(left + shaped.x_for_index(from), top),
                    point(left + shaped.x_for_index(to), top + height),
                )
            })
            .collect()
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range);
        self.selection_reversed = false;
        self.preferred_x = None;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = self.replace(range, text);
        self.selected_range = inserted.end..inserted.end;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inserted = self.replace(range, text);
        self.marked_range = (!text.is_empty()).then(|| inserted.clone());
        let start = self.offset_to_utf16(inserted.start);
        let length = text.encode_utf16().count();
        self.selected_range = selected
            .map(|s| {
                self.range_from_utf16(&(start + s.start.min(length)..start + s.end.min(length)))
            })
            .unwrap_or(inserted.end..inserted.end);
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // 最初の1文字目の変換でも候補窓がセルの場所に出るように、描画前でも枠の位置を返す。
        if !self.layout_is_current() || self.content.is_empty() {
            let height = if self.multiline && self.last_line_height > px(0.) {
                self.last_line_height
            } else {
                bounds.size.height
            };
            return Some(Bounds::new(bounds.origin, size(px(1.), height)));
        }
        let range = self.range_from_utf16(&range);
        let rects = self.line_bounds_for_range(range, bounds);
        let first = *rects.first()?;
        Some(rects.into_iter().skip(1).fold(first, |acc, rect| {
            Bounds::from_corners(
                point(acc.left().min(rect.left()), acc.top().min(rect.top())),
                point(acc.right().max(rect.right()), acc.bottom().max(rect.bottom())),
            )
        }))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        if !self.layout_is_current() || self.content.is_empty() {
            return self.bounds_for_range(range, bounds, window, cx).into_iter().collect();
        }
        let range = self.range_from_utf16(&range);
        self.line_bounds_for_range(range, bounds)
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&point)?;
        if !self.layout_is_current() {
            return None;
        }
        if self.content.is_empty() {
            return Some(0);
        }
        let line_index = self.line_for_y(local.y);
        let (range, line) = &self.last_layout[line_index];
        let x = local.x - self.indent(line_index);
        let local_index = line.closest_index_for_x(x).min(range.len());
        let snapped = snap_grapheme(&self.content[range.clone()], local_index);
        Some(self.offset_to_utf16(range.start + snapped))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct Prepaint {
    lines: Vec<(Range<usize>, ShapedLine)>,
    indents: Vec<Pixels>,
    cursor: Option<PaintQuad>,
    selections: Vec<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let input = self.input.read(cx);
        if !input.multiline {
            let mut style = Style::default();
            style.size.width = relative(1.).into();
            style.size.height = window.line_height().into();
            return (window.request_layout(style, [], cx), ());
        }
        if let Some(rows) = input.rows() {
            let mut style = Style::default();
            style.size.width = relative(1.).into();
            style.size.height = (window.line_height() * rows.len()).into();
            return (window.request_layout(style, [], cx), ());
        }
        let text = if input.content.is_empty() {
            input.placeholder.clone()
        } else {
            input.content.clone()
        };
        let text_style = window.text_style();
        let font = text_style.font();
        let color = text_style.color;
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, _| {
                let wrap_width = known.width.or(match available.width {
                    AvailableSpace::Definite(x) => Some(x),
                    AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
                });
                let (width, line_count) = match wrap_width {
                    Some(width) => {
                        let count = wrap_with_font(
                            &text,
                            width.as_f32(),
                            &font,
                            font_size.as_f32(),
                            window,
                        )
                        .len();
                        (width, count)
                    }
                    None => {
                        let ranges = newline_ranges(&text);
                        let max_width = ranges
                            .iter()
                            .map(|range| {
                                let slice = &text[range.clone()];
                                let run = TextRun {
                                    len: slice.len(),
                                    font: font.clone(),
                                    color,
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                let runs = crate::editor::backslashes(slice, vec![run]);
                                window
                                    .text_system()
                                    .shape_line(slice.to_owned().into(), font_size, &runs, None)
                                    .width
                            })
                            .fold(px(0.), Pixels::max);
                        (max_width, ranges.len())
                    }
                };
                let height = known.height.unwrap_or(line_height * line_count.max(1));
                size(width, height)
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let input = self.input.read(cx);
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let is_placeholder = input.content.is_empty();
        let (text, color) = if is_placeholder {
            (input.placeholder.clone(), input.placeholder_color.into())
        } else {
            (input.content.clone(), style.color)
        };
        let rows = input.rows().filter(|_| input.multiline && !is_placeholder);
        let indents: Vec<Pixels> = rows
            .map(|rows| rows.iter().map(|(_, indent)| px(*indent)).collect())
            .unwrap_or_default();
        let indent = |line: usize| indents.get(line).copied().unwrap_or_default();
        let marks = input.decor().filter(|_| !is_placeholder).map_or(&[][..], |d| &d.marks);
        let raw_ranges: Vec<Range<usize>> = if let Some(rows) = rows {
            rows.iter().map(|(range, _)| range.clone()).collect()
        } else if input.multiline {
            wrap_with_font(&text, bounds.size.width.as_f32(), &font, font_size.as_f32(), window)
        } else {
            std::iter::once(0..text.len()).collect()
        };
        let mut lines = Vec::with_capacity(raw_ranges.len());
        for range in raw_ranges {
            let slice = &text[range.clone()];
            // 1行の欄に改行が入っても shape_line が落ちないよう、表示だけ空白に替える。
            let display: SharedString = if !input.multiline && slice.contains(['\r', '\n']) {
                slice.replace(['\r', '\n'], " ").into()
            } else {
                slice.to_owned().into()
            };
            let run = TextRun {
                len: display.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            // 変換中の文字には下線を引く。
            let marked = input.marked_range.as_ref().filter(|_| !is_placeholder);
            let runs = styled_runs(&range, run, marks, marked);
            let runs = crate::editor::backslashes(&display, runs);
            let shaped = window.text_system().shape_line(display, font_size, &runs, None);
            let stored_range = if is_placeholder { 0..0 } else { range };
            lines.push((stored_range, shaped));
        }

        let row_height = if input.multiline { line_height } else { bounds.size.height };
        let selected = &input.selected_range;
        let (selections, cursor) = if selected.is_empty() {
            let (line_index, col) = if is_placeholder {
                (0, 0)
            } else {
                let ranges: Vec<Range<usize>> =
                    lines.iter().map(|(range, _)| range.clone()).collect();
                input.cursor_place(&ranges)
            };
            let x = bounds.left() + indent(line_index) + lines[line_index].1.x_for_index(col);
            let y = bounds.top() + row_height * line_index;
            let caret = Bounds::new(point(x, y), size(px(1.5), row_height));
            (Vec::new(), Some(fill(caret, input.accent)))
        } else {
            let mut quads = Vec::new();
            let color = Rgba { a: 0.3, ..input.accent };
            for (i, (range, shaped)) in lines.iter().enumerate() {
                let newline_selected =
                    lines.get(i + 1).is_some_and(|(next, _)| next.start > range.end)
                        && selected.start <= range.end
                        && range.end < selected.end;
                let start = selected.start.clamp(range.start, range.end) - range.start;
                let end = selected.end.clamp(range.start, range.end) - range.start;
                if start < end || newline_selected {
                    let left = bounds.left() + indent(i);
                    let x0 = left + shaped.x_for_index(start);
                    let mut x1 = left + shaped.x_for_index(end);
                    if newline_selected {
                        x1 += px(6.);
                    }
                    let top = bounds.top() + row_height * i;
                    let rect = Bounds::from_corners(point(x0, top), point(x1, top + row_height));
                    quads.push(fill(rect, color));
                }
            }
            (quads, None)
        };
        Prepaint { lines, indents, cursor, selections }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        for selection in prepaint.selections.drain(..) {
            window.paint_quad(selection);
        }
        let lines = std::mem::take(&mut prepaint.lines);
        let indents = std::mem::take(&mut prepaint.indents);
        let height = window.line_height();
        for (i, (_, line)) in lines.iter().enumerate() {
            let indent = indents.get(i).copied().unwrap_or_default();
            let origin = point(bounds.left() + indent, bounds.top() + height * i);
            let _ = line.paint_background(origin, height, gpui::TextAlign::Left, None, window, cx);
            let _ = line.paint(origin, height, gpui::TextAlign::Left, None, window, cx);
        }
        if focus.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size()).as_f32();
        self.input.update(cx, |input, _| {
            input.last_font = Some((style.font(), font_size));
            input.last_layout = lines;
            input.last_indents = indents;
            input.last_content = input.content.clone();
            input.last_bounds = Some(bounds);
            input.last_line_height = height;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("text-input")
            .w_full()
            .overflow_hidden()
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside {
                    this.set_hovered(None, cx);
                }
            }))
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::top))
            .on_action(cx.listener(Self::bottom))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// `line` の範囲の文字を、色・太さ・変換中の下線ごとに分ける。
fn styled_runs(
    line: &Range<usize>,
    base: TextRun,
    marks: &[Mark],
    composing: Option<&Range<usize>>,
) -> Vec<TextRun> {
    let mut cuts = vec![line.start, line.end];
    for range in marks.iter().map(|mark| &mark.range).chain(composing) {
        cuts.extend([range.start, range.end].map(|at| at.clamp(line.start, line.end)));
    }
    cuts.sort_unstable();
    cuts.dedup();
    if cuts.len() < 2 {
        return vec![base];
    }
    cuts.windows(2)
        .map(|two| {
            let at = two[0];
            let mut run = TextRun { len: two[1] - at, ..base.clone() };
            // 重なったときは、後の印を重ねる。
            for mark in marks.iter().filter(|mark| mark.range.contains(&at)) {
                if let Some(color) = mark.color {
                    run.color = color.into();
                }
                if mark.bold {
                    run.font.weight = FontWeight::BOLD;
                }
                run.background_color = mark.back.map(Into::into).or(run.background_color);
            }
            if composing.is_some_and(|range| range.contains(&at)) {
                run.underline =
                    Some(UnderlineStyle { color: Some(run.color), thickness: px(1.), wavy: false });
            }
            run
        })
        .collect()
}

/// 改行だけで行の範囲を分ける。必ず1行以上を返す。
fn newline_ranges(text: &str) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        let body = line.strip_suffix('\r').unwrap_or(line);
        lines.push(start..start + body.len());
        start += line.len() + 1;
    }
    lines
}

/// 貼り付け文字の改行を整える。複数行は `\n` にそろえ、1行は空白にする。
fn normalize_paste(text: &str, multiline: bool) -> String {
    if multiline {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.replace(['\r', '\n'], " ")
    }
}

/// 文字のバイト位置から、見えている行番号と、その行の中のバイト位置を求める。
/// 折り返しの境目は、次の行の頭にする。
fn line_and_column(ranges: &[Range<usize>], offset: usize) -> (usize, usize) {
    if ranges.is_empty() {
        return (0, 0);
    }
    let line = ranges.partition_point(|range| range.start <= offset).saturating_sub(1);
    let range = &ranges[line];
    (line, offset.min(range.end).saturating_sub(range.start))
}

/// 行の中のバイト位置を、最も近い書記素の境目に寄せる。
fn snap_grapheme(line: &str, offset: usize) -> usize {
    let offset = offset.min(line.len());
    let mut prev = 0;
    for (index, _) in line.grapheme_indices(true) {
        if index == offset {
            return offset;
        }
        if index > offset {
            return if offset - prev < index - offset { prev } else { index };
        }
        prev = index;
    }
    if offset == line.len() || line.len() - offset <= offset - prev { line.len() } else { prev }
}

/// 行の中で `offset` より手前の書記素の始まりを返す。
fn prev_grapheme(line: &str, offset: usize) -> usize {
    line.grapheme_indices(true)
        .rev()
        .find_map(|(index, _)| (index < offset).then_some(index))
        .unwrap_or(0)
}

/// 行の中で `count` 番目の書記素の始まりを返す。
fn nth_grapheme_offset(line: &str, count: usize) -> usize {
    line.grapheme_indices(true).nth(count).map_or(line.len(), |(index, _)| index)
}

/// 上下へ1行動かした先のバイト位置と、行を移れたかを返す。
/// 最初の行で上なら先頭へ、最後の行で下なら末尾へ動かして false。
fn vertical_move(
    text: &str,
    ranges: &[Range<usize>],
    offset: usize,
    down: bool,
    target_x: f32,
    index_for_x: impl FnOnce(usize, f32) -> usize,
) -> (usize, bool) {
    if ranges.is_empty() {
        return (if down { text.len() } else { 0 }, false);
    }
    let (line, _) = line_and_column(ranges, offset);
    let target = if down {
        if line + 1 >= ranges.len() {
            return (text.len(), false);
        }
        line + 1
    } else {
        if line == 0 {
            return (0, false);
        }
        line - 1
    };
    let range = &ranges[target];
    let body = &text[range.clone()];
    let mut local = snap_grapheme(body, index_for_x(target, target_x));
    // 折り返し行の末尾は、次の行の頭と同じ位置になる。行をまたがないよう1文字手前にする。
    let wrapped = ranges.get(target + 1).is_some_and(|next| next.start == range.end);
    if wrapped && local >= body.len() && !body.is_empty() {
        local = prev_grapheme(body, body.len());
    }
    (range.start + local, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::wrap::wrap;

    fn char_width(part: &str) -> f32 {
        if part.is_ascii() { 5. } else { 10. }
    }

    fn x_for_col(line: &str, col: usize) -> f32 {
        line[..col].graphemes(true).map(char_width).sum()
    }

    fn index_for_x(line: &str, target_x: f32) -> usize {
        let mut x = 0.;
        for (index, part) in line.grapheme_indices(true) {
            let wide = char_width(part);
            if target_x < x + wide / 2. {
                return index;
            }
            x += wide;
        }
        line.len()
    }

    #[test]
    fn wrapped_boundary_moves_to_next_line_start() {
        let text = "abcdef";
        let ranges = wrap(text, 15., char_width);
        assert_eq!(ranges, [0..3, 3..6]);

        assert_eq!(line_and_column(&ranges, 0), (0, 0));
        assert_eq!(line_and_column(&ranges, 2), (0, 2));
        assert_eq!(line_and_column(&ranges, 3), (1, 0));
        assert_eq!(line_and_column(&ranges, 6), (1, 3));

        // 2行目の末尾（x=15）から上へ移るとき、折り返しの境目(3)ではなく1行目の最後(2)に着く。
        let (up, moved) = vertical_move(text, &ranges, 6, false, 15., |i, x| {
            index_for_x(&text[ranges[i].clone()], x)
        });
        assert_eq!((up, moved), (2, true));
        assert_eq!(line_and_column(&ranges, up), (0, 2));

        // 覚えた x=15 のまま下へ戻すと、2行目の末尾へ戻る。
        let (down, moved) = vertical_move(text, &ranges, up, true, 15., |i, x| {
            index_for_x(&text[ranges[i].clone()], x)
        });
        assert_eq!((down, moved), (6, true));

        // 1行目から上は先頭へ動かして false。
        assert_eq!(
            vertical_move(text, &ranges, up, false, 15., |i, x| index_for_x(
                &text[ranges[i].clone()],
                x
            )),
            (0, false)
        );
    }

    #[test]
    fn empty_lines_keep_remembered_x() {
        let text = "abcd\n\nefgh";
        let ranges = wrap(text, 100., char_width);
        assert_eq!(ranges, [0..4, 5..5, 6..10]);
        assert_eq!(line_and_column(&ranges, 4), (0, 4));
        assert_eq!(line_and_column(&ranges, 5), (1, 0));
        assert_eq!(line_and_column(&ranges, 6), (2, 0));

        let x = x_for_col(&text[ranges[0].clone()], 3);
        let (at_empty, moved) = vertical_move(text, &ranges, 3, true, x, |i, x| {
            index_for_x(&text[ranges[i].clone()], x)
        });
        assert_eq!((at_empty, moved), (5, true));
        let (at_bottom, moved) = vertical_move(text, &ranges, at_empty, true, x, |i, x| {
            index_for_x(&text[ranges[i].clone()], x)
        });
        assert_eq!((at_bottom, moved), (9, true));

        // 空行だけの文でも端まで動ける。
        let blanks = "\n\n";
        let ranges = wrap(blanks, 100., char_width);
        assert_eq!(ranges, [0..0, 1..1, 2..2]);
        assert_eq!(vertical_move(blanks, &ranges, 0, true, 0., |_, _| 0), (1, true));
        assert_eq!(vertical_move(blanks, &ranges, 1, true, 0., |_, _| 0), (2, true));
        assert_eq!(vertical_move(blanks, &ranges, 2, true, 0., |_, _| 0), (2, false));
        assert_eq!(vertical_move(blanks, &ranges, 0, false, 0., |_, _| 0), (0, false));
    }

    #[test]
    fn trailing_newline_forms_last_empty_line() {
        let text = "abc\n";
        let ranges = wrap(text, 100., char_width);
        assert_eq!(ranges, [0..3, 4..4]);
        assert_eq!(line_and_column(&ranges, 3), (0, 3));
        assert_eq!(line_and_column(&ranges, 4), (1, 0));

        let x = x_for_col(&text[ranges[0].clone()], 2);
        assert_eq!(
            vertical_move(text, &ranges, 2, true, x, |i, x| index_for_x(
                &text[ranges[i].clone()],
                x
            )),
            (4, true)
        );
        assert_eq!(
            vertical_move(text, &ranges, 4, true, x, |i, x| index_for_x(
                &text[ranges[i].clone()],
                x
            )),
            (4, false)
        );
        assert_eq!(
            vertical_move(text, &ranges, 4, false, x, |i, x| index_for_x(
                &text[ranges[i].clone()],
                x
            )),
            (2, true)
        );
    }

    #[test]
    fn emoji_ligature_stays_on_grapheme_boundary() {
        let family = "👨‍👩‍👧";
        let text = format!("{family}あ");
        let ranges = wrap(&text, 10., char_width);
        assert_eq!(ranges, [0..family.len(), family.len()..text.len()]);
        assert_eq!(line_and_column(&ranges, family.len()), (1, 0));

        // 1文字だけの折り返し行へ上るとき、絵文字の合字の途中に入らず先頭(0)に着く。
        let (up, moved) = vertical_move(&text, &ranges, text.len(), false, 10., |i, x| {
            index_for_x(&text[ranges[i].clone()], x)
        });
        assert_eq!((up, moved), (0, true));

        // index_for_x が合字の途中のバイト位置を返しても、書記素の境目に寄せる。
        let joined = format!("{family}a\nb");
        let ranges = wrap(&joined, 100., char_width);
        let (snapped, moved) = vertical_move(&joined, &ranges, joined.len(), false, 5., |_, _| 4);
        assert!(moved);
        assert!(snapped == 0 || snapped == family.len());
    }

    #[test]
    fn runs_follow_marks_and_composition() {
        let base = TextRun {
            len: 6,
            font: gpui::font("x"),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let red = gpui::rgb(0xff0000);
        let mark = |range, bold| Mark { range, color: Some(red), bold, back: None, id: None };
        let runs = styled_runs(&(2..8), base.clone(), &[mark(0..4, true), mark(5..6, false)], None);
        let shown: Vec<_> =
            runs.iter().map(|run| (run.len, run.font.weight == FontWeight::BOLD)).collect();
        assert_eq!(shown, [(2, true), (1, false), (1, false), (2, false)]);
        assert_eq!(runs[2].color, red.into());
        let runs = styled_runs(&(2..8), base.clone(), &[], Some(&(3..5)));
        assert_eq!(runs.iter().map(|run| run.len).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(runs[1].underline.is_some());
        assert_eq!(styled_runs(&(4..4), base, &[], None).len(), 1);
    }

    #[test]
    fn paste_normalization_respects_mode() {
        assert_eq!(normalize_paste("a\r\nb\rc\nd", true), "a\nb\nc\nd");
        assert_eq!(normalize_paste("a\r\nb\rc\nd", false), "a  b c d");
    }
}
