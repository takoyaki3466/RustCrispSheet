//! セルの書式（文字・色・罫線・配置）と結合。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};

use crate::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use crate::layout::Area;

/// RGB の色。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const BLACK: Self = Self::new(0, 0, 0);
    pub const WHITE: Self = Self::new(255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// 罫線の種類。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BorderKind {
    #[default]
    None,
    Thin,
    Medium,
    Thick,
    Dashed,
    Dotted,
    Double,
}

/// 1辺の罫線。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Border {
    pub kind: BorderKind,
    /// `None` は自動の色。
    pub color: Option<Color>,
}

impl Border {
    pub const NONE: Self = Self { kind: BorderKind::None, color: None };

    pub const fn new(kind: BorderKind, color: Option<Color>) -> Self {
        match kind {
            BorderKind::None => Self::NONE,
            _ => Self { kind, color },
        }
    }
}

/// 上下左右の罫線。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Borders {
    pub top: Border,
    pub bottom: Border,
    pub left: Border,
    pub right: Border,
}

/// 横の配置。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Horizontal {
    #[default]
    General,
    Left,
    Center,
    Right,
    /// 選択範囲内で中央（結合せずに見出しを中央へ置く）。
    CenterAcross,
}

/// 縦の配置。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Vertical {
    Top,
    Center,
    #[default]
    Bottom,
}

/// Excel の文字の大きさの上限（pt）。
const MIN_FONT_SIZE: f32 = 1.0;
const MAX_FONT_SIZE: f32 = 409.0;
const MAX_INDENT: u8 = 250;
/// 新しいブックの書体。日本語版の Excel と同じ。
pub const DEFAULT_FONT: &str = "游ゴシック";

/// 1セル分の書式。表示形式は `Book` の `Cell.format` が持つため含めない。
#[derive(Clone, Debug, PartialEq)]
pub struct CellStyle {
    pub font_name: Arc<str>,
    pub font_size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    /// 文字色。`None` は標準（自動）。
    pub text_color: Option<Color>,
    /// 塗りつぶし。`None` は塗りなし。
    pub fill: Option<Color>,
    pub borders: Borders,
    pub horizontal: Horizontal,
    pub vertical: Vertical,
    pub wrap: bool,
    pub indent: u8,
}

impl Default for CellStyle {
    fn default() -> Self {
        Self {
            font_name: Arc::from(DEFAULT_FONT),
            font_size: 11.0,
            bold: false,
            italic: false,
            underline: false,
            strikethrough: false,
            text_color: None,
            fill: None,
            borders: Borders::default(),
            horizontal: Horizontal::General,
            vertical: Vertical::Bottom,
            wrap: false,
            indent: 0,
        }
    }
}

// 文字の大きさは、いつも有限の数。
impl Eq for CellStyle {}

impl Hash for CellStyle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash_key().hash(state);
    }
}

impl CellStyle {
    /// 一部だけを変える指定を当てた、新しい書式を返す。
    pub fn patched(&self, patch: &StylePatch) -> Self {
        patch.apply_to(self)
    }

    fn hash_key(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.font_name.hash(&mut hasher);
        font_size_bits(self.font_size).hash(&mut hasher);
        self.bold.hash(&mut hasher);
        self.italic.hash(&mut hasher);
        self.underline.hash(&mut hasher);
        self.strikethrough.hash(&mut hasher);
        self.text_color.hash(&mut hasher);
        self.fill.hash(&mut hasher);
        self.borders.hash(&mut hasher);
        self.horizontal.hash(&mut hasher);
        self.vertical.hash(&mut hasher);
        self.wrap.hash(&mut hasher);
        self.indent.hash(&mut hasher);
        hasher.finish()
    }

    fn same(&self, other: &Self) -> bool {
        self.font_name == other.font_name
            && font_size_bits(self.font_size) == font_size_bits(other.font_size)
            && self.bold == other.bold
            && self.italic == other.italic
            && self.underline == other.underline
            && self.strikethrough == other.strikethrough
            && self.text_color == other.text_color
            && self.fill == other.fill
            && self.borders == other.borders
            && self.horizontal == other.horizontal
            && self.vertical == other.vertical
            && self.wrap == other.wrap
            && self.indent == other.indent
    }
}

fn font_size_bits(size: f32) -> u32 {
    if size.is_nan() {
        f32::NAN.to_bits()
    } else if size == 0.0 {
        0.0f32.to_bits()
    } else {
        size.to_bits()
    }
}

fn clean_border(border: Border) -> Border {
    Border::new(border.kind, border.color)
}

/// 書式の一部だけを変える指定。`None` の項目は変えない。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StylePatch {
    pub font_name: Option<Arc<str>>,
    pub font_size: Option<f32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    /// `Some(None)` で自動（既定）へ戻す。
    pub text_color: Option<Option<Color>>,
    /// `Some(None)` で塗りを消す。
    pub fill: Option<Option<Color>>,
    pub border_top: Option<Border>,
    pub border_bottom: Option<Border>,
    pub border_left: Option<Border>,
    pub border_right: Option<Border>,
    pub horizontal: Option<Horizontal>,
    pub vertical: Option<Vertical>,
    pub wrap: Option<bool>,
    pub indent: Option<u8>,
}

impl StylePatch {
    pub fn is_empty(&self) -> bool {
        self.font_name.is_none()
            && self.font_size.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.strikethrough.is_none()
            && self.text_color.is_none()
            && self.fill.is_none()
            && self.border_top.is_none()
            && self.border_bottom.is_none()
            && self.border_left.is_none()
            && self.border_right.is_none()
            && self.horizontal.is_none()
            && self.vertical.is_none()
            && self.wrap.is_none()
            && self.indent.is_none()
    }

    pub fn apply_to(&self, base: &CellStyle) -> CellStyle {
        let mut style = base.clone();
        if let Some(name) = &self.font_name
            && !name.is_empty()
        {
            style.font_name = Arc::clone(name);
        }
        if let Some(size) = self.font_size
            && size.is_finite()
            && size > 0.0
        {
            style.font_size = size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        }
        if let Some(bold) = self.bold {
            style.bold = bold;
        }
        if let Some(italic) = self.italic {
            style.italic = italic;
        }
        if let Some(underline) = self.underline {
            style.underline = underline;
        }
        if let Some(strikethrough) = self.strikethrough {
            style.strikethrough = strikethrough;
        }
        if let Some(color) = self.text_color {
            style.text_color = color;
        }
        if let Some(fill) = self.fill {
            style.fill = fill;
        }
        if let Some(border) = self.border_top {
            style.borders.top = clean_border(border);
        }
        if let Some(border) = self.border_bottom {
            style.borders.bottom = clean_border(border);
        }
        if let Some(border) = self.border_left {
            style.borders.left = clean_border(border);
        }
        if let Some(border) = self.border_right {
            style.borders.right = clean_border(border);
        }
        if let Some(horizontal) = self.horizontal {
            style.horizontal = horizontal;
        }
        if let Some(vertical) = self.vertical {
            style.vertical = vertical;
        }
        if let Some(wrap) = self.wrap {
            style.wrap = wrap;
        }
        if let Some(indent) = self.indent {
            style.indent = indent.min(MAX_INDENT);
        }
        style
    }
}

/// 補集合を書き出す上限。これ以下なら「残りの行」を先に固定して全行・全列を速く塗る。
const COMPLEMENT_LIMIT: u32 = 1024;

/// 1シート分の書式。優先は セル > 行 > 列 > 標準。
/// 履歴が前後の姿を持てるよう、複製は `Arc` の参照数だけで済む。
#[derive(Clone, Debug)]
pub struct StyleSheet {
    default: Arc<CellStyle>,
    cells: Arc<BTreeMap<Pos, Arc<CellStyle>>>,
    rows: Arc<BTreeMap<u32, Arc<CellStyle>>>,
    cols: Arc<BTreeMap<u32, Arc<CellStyle>>>,
    /// 同じ内容の書式を `Arc` で共有するための弱い参照の一覧。
    pool: Arc<HashMap<u64, Vec<Weak<CellStyle>>>>,
}

impl Default for StyleSheet {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for StyleSheet {
    fn eq(&self, other: &Self) -> bool {
        self.same_styles(other)
    }
}

impl StyleSheet {
    pub fn new() -> Self {
        Self {
            default: Arc::new(CellStyle::default()),
            cells: Arc::new(BTreeMap::new()),
            rows: Arc::new(BTreeMap::new()),
            cols: Arc::new(BTreeMap::new()),
            pool: Arc::new(HashMap::new()),
        }
    }

    pub fn default_style(&self) -> Arc<CellStyle> {
        Arc::clone(&self.default)
    }

    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
            && self.rows.is_empty()
            && self.cols.is_empty()
            && *self.default == CellStyle::default()
    }

    /// 標準の書式だけを決めた、空の一覧。
    pub fn with_default(style: CellStyle) -> Self {
        Self { default: Arc::new(style), ..Self::new() }
    }

    /// ファイルから読んだ書式を入れる。`cells` は、行・列の書式と違うものだけにする。
    pub fn load(
        style: Arc<CellStyle>,
        columns: BTreeMap<u32, Arc<CellStyle>>,
        rows: BTreeMap<u32, Arc<CellStyle>>,
        cells: BTreeMap<Pos, Arc<CellStyle>>,
    ) -> Self {
        let mut pool: HashMap<u64, Vec<Weak<CellStyle>>> = HashMap::new();
        for style in columns.values().chain(rows.values()).chain(cells.values()) {
            let known = pool.entry(style.hash_key()).or_default();
            if known.len() < 8 && !known.iter().any(|old| old.as_ptr() == Arc::as_ptr(style)) {
                known.push(Arc::downgrade(style));
            }
        }
        Self {
            default: style,
            cells: Arc::new(cells),
            rows: Arc::new(rows),
            cols: Arc::new(columns),
            pool: Arc::new(pool),
        }
    }

    /// 書式を付けた行・セルのある行の番号。
    pub fn styled_rows(&self) -> std::collections::BTreeSet<u32> {
        self.rows.keys().copied().chain(self.cells.keys().map(|at| at.row)).collect()
    }

    pub fn row_style(&self, row: u32) -> Option<&Arc<CellStyle>> {
        self.rows.get(&row)
    }

    pub fn column_style(&self, column: u32) -> Option<&Arc<CellStyle>> {
        self.cols.get(&column)
    }

    pub fn styled_columns(&self) -> &BTreeMap<u32, Arc<CellStyle>> {
        &self.cols
    }

    /// いずれかの書式で折り返しが有効か。
    pub(crate) fn has_wrap(&self) -> bool {
        self.default.wrap
            || self.cols.values().any(|s| s.wrap)
            || self.rows.values().any(|s| s.wrap)
            || self.cells.values().any(|s| s.wrap)
    }

    /// 列または標準の書式で折り返しが有効か。
    pub(crate) fn has_wide_wrap(&self) -> bool {
        self.default.wrap || self.cols.values().any(|s| s.wrap)
    }

    pub(crate) fn cell_styles(&self) -> &BTreeMap<Pos, Arc<CellStyle>> {
        &self.cells
    }

    pub(crate) fn row_styles(&self) -> &BTreeMap<u32, Arc<CellStyle>> {
        &self.rows
    }

    pub(crate) fn same_styles(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.default, &other.default) || self.default == other.default)
            && (Arc::ptr_eq(&self.cells, &other.cells) || self.cells == other.cells)
            && (Arc::ptr_eq(&self.rows, &other.rows) || self.rows == other.rows)
            && (Arc::ptr_eq(&self.cols, &other.cols) || self.cols == other.cols)
    }

    pub(crate) fn same_cell_map(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cells, &other.cells)
    }

    pub(crate) fn same_row_map(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.rows, &other.rows)
    }

    /// 1行の中の、行・列とは別に書式を付けたセル。
    pub fn cells_in_row(&self, row: u32) -> impl Iterator<Item = (u32, &Arc<CellStyle>)> {
        self.cells
            .range(Pos::new(row, 1)..=Pos::new(row, MAX_COLUMNS))
            .map(|(at, style)| (at.column, style))
    }

    /// 指定したセルの書式。範囲外は標準を返す。
    pub fn get(&self, at: Pos) -> Arc<CellStyle> {
        if !at.is_valid() {
            return Arc::clone(&self.default);
        }
        if let Some(style) = self.cells.get(&at) {
            return Arc::clone(style);
        }
        if let Some(style) = self.rows.get(&at.row) {
            return Arc::clone(style);
        }
        if let Some(style) = self.cols.get(&at.column) {
            return Arc::clone(style);
        }
        Arc::clone(&self.default)
    }

    /// 書式のないセルに、ほかのセルの書式を写す。
    pub(crate) fn copy_to_plain(&mut self, from: Pos, to: Pos) {
        let style = self.get(from);
        if to.is_valid() && !self.cells.contains_key(&to) && self.get(to) != style {
            Arc::make_mut(&mut self.cells).insert(to, style);
        }
    }

    /// 範囲に書式を当てる。全行・全列・シート全体でも、持っている要素だけを更新する。
    pub fn apply(&mut self, area: Area, patch: &StylePatch) {
        if patch.is_empty() {
            return;
        }
        let Some(area) = normalize_area(area) else { return };
        let full_rows = area.first.column == 1 && area.last.column == MAX_COLUMNS;
        let full_cols = area.first.row == 1 && area.last.row == MAX_ROWS;
        if full_rows && full_cols {
            self.apply_all(patch);
        } else if full_rows {
            self.apply_rows(area.first.row, area.last.row, patch);
        } else if full_cols {
            self.apply_columns(area.first.column, area.last.column, patch);
        } else {
            self.apply_rect(area, patch);
        }
    }

    /// 範囲の外枠に罫線を引く。
    pub fn set_outer_border(&mut self, area: Area, border: Border) {
        let Some(area) = normalize_area(area) else { return };
        let border = clean_border(border);
        let (r1, r2) = (area.first.row, area.last.row);
        let (c1, c2) = (area.first.column, area.last.column);
        self.apply(
            Area { first: Pos::new(r1, c1), last: Pos::new(r1, c2) },
            &StylePatch { border_top: Some(border), ..Default::default() },
        );
        self.apply(
            Area { first: Pos::new(r2, c1), last: Pos::new(r2, c2) },
            &StylePatch { border_bottom: Some(border), ..Default::default() },
        );
        self.apply(
            Area { first: Pos::new(r1, c1), last: Pos::new(r2, c1) },
            &StylePatch { border_left: Some(border), ..Default::default() },
        );
        self.apply(
            Area { first: Pos::new(r1, c2), last: Pos::new(r2, c2) },
            &StylePatch { border_right: Some(border), ..Default::default() },
        );
    }

    /// 範囲の格子（外枠と内側すべて）に罫線を引く。
    pub fn set_grid_borders(&mut self, area: Area, border: Border) {
        let border = clean_border(border);
        self.apply(
            area,
            &StylePatch {
                border_top: Some(border),
                border_bottom: Some(border),
                border_left: Some(border),
                border_right: Some(border),
                ..Default::default()
            },
        );
    }

    /// 行または列を挿入する。新しくできた行・列は、手前の行・列の書式を引き継ぐ。
    pub fn insert_lines(&mut self, axis: Axis, at: u32, count: u32) {
        let limit = axis.limit();
        if at == 0 || count == 0 || at > limit {
            return;
        }
        let end = at.saturating_add(count).min(limit + 1);
        let inherit = at.checked_sub(1).filter(|&prev| prev >= 1);
        match axis {
            Axis::Rows => {
                let mut rows = BTreeMap::new();
                for (&row, style) in self.rows.iter() {
                    if row < at {
                        rows.insert(row, Arc::clone(style));
                    } else if let Some(moved) = row.checked_add(count).filter(|&r| r <= limit) {
                        rows.insert(moved, Arc::clone(style));
                    }
                }
                if let Some(prev) = inherit
                    && let Some(style) = self.rows.get(&prev)
                {
                    for row in at..end {
                        rows.insert(row, Arc::clone(style));
                    }
                }
                let mut cells = BTreeMap::new();
                for (&pos, style) in self.cells.iter() {
                    if pos.row < at {
                        cells.insert(pos, Arc::clone(style));
                    } else if let Some(moved) = pos.row.checked_add(count).filter(|&r| r <= limit) {
                        cells.insert(Pos::new(moved, pos.column), Arc::clone(style));
                    }
                }
                if let Some(prev) = inherit {
                    let prev_cells: Vec<(u32, Arc<CellStyle>)> = self
                        .cells
                        .range(Pos::new(prev, 1)..=Pos::new(prev, MAX_COLUMNS))
                        .map(|(pos, style)| (pos.column, Arc::clone(style)))
                        .collect();
                    for (column, style) in prev_cells {
                        for row in at..end {
                            cells.insert(Pos::new(row, column), Arc::clone(&style));
                        }
                    }
                }
                self.rows = Arc::new(rows);
                self.cells = Arc::new(cells);
            }
            Axis::Columns => {
                let mut cols = BTreeMap::new();
                for (&col, style) in self.cols.iter() {
                    if col < at {
                        cols.insert(col, Arc::clone(style));
                    } else if let Some(moved) = col.checked_add(count).filter(|&c| c <= limit) {
                        cols.insert(moved, Arc::clone(style));
                    }
                }
                if let Some(prev) = inherit
                    && let Some(style) = self.cols.get(&prev)
                {
                    for col in at..end {
                        cols.insert(col, Arc::clone(style));
                    }
                }
                let mut cells = BTreeMap::new();
                let mut prev_cells = Vec::new();
                for (&pos, style) in self.cells.iter() {
                    if inherit == Some(pos.column) {
                        prev_cells.push((pos.row, Arc::clone(style)));
                    }
                    if pos.column < at {
                        cells.insert(pos, Arc::clone(style));
                    } else if let Some(moved) =
                        pos.column.checked_add(count).filter(|&c| c <= limit)
                    {
                        cells.insert(Pos::new(pos.row, moved), Arc::clone(style));
                    }
                }
                for (row, style) in prev_cells {
                    for col in at..end {
                        cells.insert(Pos::new(row, col), Arc::clone(&style));
                    }
                }
                self.cols = Arc::new(cols);
                self.cells = Arc::new(cells);
            }
        }
    }

    /// 行または列を削除する。
    pub fn delete_lines(&mut self, axis: Axis, at: u32, count: u32) {
        let limit = axis.limit();
        if at == 0 || count == 0 || at > limit {
            return;
        }
        let count = count.min(limit - at + 1);
        let end = at + count;
        match axis {
            Axis::Rows => {
                let rows: BTreeMap<_, _> = self
                    .rows
                    .iter()
                    .filter_map(|(&row, style)| {
                        let moved = if row < at {
                            row
                        } else if row < end {
                            return None;
                        } else {
                            row - count
                        };
                        Some((moved, Arc::clone(style)))
                    })
                    .collect();
                let cells: BTreeMap<_, _> = self
                    .cells
                    .iter()
                    .filter_map(|(&pos, style)| {
                        let moved = axis.after_delete(pos, at, count)?;
                        Some((moved, Arc::clone(style)))
                    })
                    .collect();
                self.rows = Arc::new(rows);
                self.cells = Arc::new(cells);
            }
            Axis::Columns => {
                let cols: BTreeMap<_, _> = self
                    .cols
                    .iter()
                    .filter_map(|(&col, style)| {
                        let moved = if col < at {
                            col
                        } else if col < end {
                            return None;
                        } else {
                            col - count
                        };
                        Some((moved, Arc::clone(style)))
                    })
                    .collect();
                let cells: BTreeMap<_, _> = self
                    .cells
                    .iter()
                    .filter_map(|(&pos, style)| {
                        let moved = axis.after_delete(pos, at, count)?;
                        Some((moved, Arc::clone(style)))
                    })
                    .collect();
                self.cols = Arc::new(cols);
                self.cells = Arc::new(cells);
            }
        }
    }

    /// `self` の `src_area` にある書式を、同じシート内の `dst_area` へ移す。
    /// 元の範囲で重ならない部分は標準書式に戻す。
    pub(crate) fn move_area_within(&mut self, src_area: Area, dst_area: Area) {
        if self.is_empty() || src_area == dst_area {
            return;
        }
        let snap = self.clone();
        self.clear_area(src_area);
        self.copy_area_from(&snap, src_area, dst_area);
    }

    /// `src` の `src_area` にある書式を `dst` の `dst_area` へ移す。
    /// 元の範囲は標準書式に戻す。
    pub(crate) fn move_area_between(
        src: &mut Self,
        src_area: Area,
        dst: &mut Self,
        dst_area: Area,
    ) {
        if src.is_empty() && dst.is_empty() {
            return;
        }
        let snap = src.clone();
        src.clear_area(src_area);
        dst.copy_area_from(&snap, src_area, dst_area);
    }

    // ---- 内部 ----

    fn set_cell_exact(&mut self, pos: Pos, style: Arc<CellStyle>) {
        let interned = self.intern((*style).clone());
        let same_as_fallback = interned.same(self.fallback(pos));
        let cells = Arc::make_mut(&mut self.cells);
        if same_as_fallback {
            cells.remove(&pos);
        } else {
            cells.insert(pos, interned);
        }
    }

    fn clear_area(&mut self, area: Area) {
        if self.is_empty() {
            return;
        }
        let Some(area) = normalize_area(area) else { return };
        let (r1, r2) = (area.first.row, area.last.row);
        let (c1, c2) = (area.first.column, area.last.column);
        let full_rows = c1 == 1 && c2 == MAX_COLUMNS;
        let full_cols = r1 == 1 && r2 == MAX_ROWS;
        let clean = CellStyle::default();
        let default_is_clean = self.default.same(&clean);

        if full_rows && full_cols {
            *self = Self::new();
            return;
        }
        if full_rows && default_is_clean && self.cols.is_empty() {
            let rows = Arc::make_mut(&mut self.rows);
            let remove_rows: Vec<u32> = rows.range(r1..=r2).map(|(&r, _)| r).collect();
            for row in remove_rows {
                rows.remove(&row);
            }
            let cells = Arc::make_mut(&mut self.cells);
            let remove_cells: Vec<Pos> = cells
                .range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS))
                .map(|(&pos, _)| pos)
                .collect();
            for pos in remove_cells {
                cells.remove(&pos);
            }
            return;
        }
        if full_cols && default_is_clean && self.rows.is_empty() {
            let cols = Arc::make_mut(&mut self.cols);
            let remove_cols: Vec<u32> = cols.range(c1..=c2).map(|(&c, _)| c).collect();
            for col in remove_cols {
                cols.remove(&col);
            }
            let cells = Arc::make_mut(&mut self.cells);
            cells.retain(|pos, _| !(c1..=c2).contains(&pos.column));
            return;
        }
        if !full_rows
            && !full_cols
            && default_is_clean
            && self.rows.range(r1..=r2).next().is_none()
            && self.cols.range(c1..=c2).next().is_none()
        {
            let cells = Arc::make_mut(&mut self.cells);
            let remove_cells: Vec<Pos> = cells
                .range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS))
                .filter(|(pos, _)| (c1..=c2).contains(&pos.column))
                .map(|(&pos, _)| pos)
                .collect();
            for pos in remove_cells {
                cells.remove(&pos);
            }
            return;
        }
        let reset = full_patch(&clean);
        self.apply(area, &reset);
    }

    fn copy_area_from(&mut self, src: &Self, src_area: Area, dst_area: Area) {
        let (Some(src_area), Some(dst_area)) = (normalize_area(src_area), normalize_area(dst_area))
        else {
            return;
        };
        let (r1, r2) = (src_area.first.row, src_area.last.row);
        let (c1, c2) = (src_area.first.column, src_area.last.column);
        let (dr1, dr2) = (dst_area.first.row, dst_area.last.row);
        let (dc1, dc2) = (dst_area.first.column, dst_area.last.column);
        let drow = i64::from(dr1) - i64::from(r1);
        let dcol = i64::from(dc1) - i64::from(c1);
        let full_rows = c1 == 1 && c2 == MAX_COLUMNS;
        let full_cols = r1 == 1 && r2 == MAX_ROWS;

        if full_rows && full_cols {
            *self = src.clone();
            return;
        }

        self.clear_area(dst_area);
        if src.is_empty() {
            return;
        }

        let clean = CellStyle::default();
        if full_cols {
            let mut col_updates = Vec::with_capacity((c2 - c1 + 1) as usize);
            for c in c1..=c2 {
                let dc = (i64::from(c) + dcol) as u32;
                let base = src.cols.get(&c).unwrap_or(&src.default);
                col_updates.push((dc, self.intern((**base).clone())));
            }
            {
                let cols_map = Arc::make_mut(&mut self.cols);
                for (dc, style) in col_updates {
                    if style.same(&self.default) {
                        cols_map.remove(&dc);
                    } else {
                        cols_map.insert(dc, style);
                    }
                }
            }
            let affected_rows: Vec<u32> = {
                let mut rows: Vec<u32> = src.rows.keys().chain(self.rows.keys()).copied().collect();
                rows.sort_unstable();
                rows.dedup();
                rows
            };
            for row in affected_rows {
                for c in c1..=c2 {
                    let dc = (i64::from(c) + dcol) as u32;
                    let wanted = src.get(Pos::new(row, c));
                    self.set_cell_exact(Pos::new(row, dc), wanted);
                }
            }
            for (&pos, style) in src.cells.iter() {
                if (c1..=c2).contains(&pos.column) {
                    let dc = (i64::from(pos.column) + dcol) as u32;
                    self.set_cell_exact(Pos::new(pos.row, dc), Arc::clone(style));
                }
            }
            return;
        }

        if full_rows {
            let span = r2 - r1 + 1;
            if src.default.same(&clean) && src.cols.is_empty() {
                let row_items: Vec<(u32, Arc<CellStyle>)> = src
                    .rows
                    .range(r1..=r2)
                    .map(|(&r, s)| ((i64::from(r) + drow) as u32, Arc::clone(s)))
                    .collect();
                let mut interned_rows = Vec::with_capacity(row_items.len());
                for (dr, style) in row_items {
                    interned_rows.push((dr, self.intern((*style).clone())));
                }
                let no_cols = self.cols.is_empty();
                {
                    let rows_map = Arc::make_mut(&mut self.rows);
                    for (dr, style) in interned_rows {
                        if no_cols && style.same(&self.default) {
                            rows_map.remove(&dr);
                        } else {
                            rows_map.insert(dr, style);
                        }
                    }
                }
                for (&pos, style) in src.cells.range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS)) {
                    let dr = (i64::from(pos.row) + drow) as u32;
                    self.set_cell_exact(Pos::new(dr, pos.column), Arc::clone(style));
                }
                return;
            }
            let outside = MAX_ROWS - span;
            if outside <= COMPLEMENT_LIMIT && outside < span {
                self.freeze_rows((1..dr1).chain(dr2 + 1..=MAX_ROWS));
                self.default = Arc::new((*src.default).clone());
                let mut new_cols = BTreeMap::new();
                for (&c, style) in src.cols.iter() {
                    let interned = self.intern((**style).clone());
                    if !interned.same(&self.default) {
                        new_cols.insert(c, interned);
                    }
                }
                self.cols = Arc::new(new_cols);
                {
                    let rows_map = Arc::make_mut(&mut self.rows);
                    let in_dst: Vec<u32> = rows_map.range(dr1..=dr2).map(|(&r, _)| r).collect();
                    for dr in in_dst {
                        rows_map.remove(&dr);
                    }
                }
                let src_rows: Vec<(u32, Arc<CellStyle>)> = src
                    .rows
                    .range(r1..=r2)
                    .map(|(&r, s)| ((i64::from(r) + drow) as u32, Arc::clone(s)))
                    .collect();
                for (dr, style) in src_rows {
                    let interned = self.intern((*style).clone());
                    Arc::make_mut(&mut self.rows).insert(dr, interned);
                }
                for (&pos, style) in src.cells.range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS)) {
                    let dr = (i64::from(pos.row) + drow) as u32;
                    self.set_cell_exact(Pos::new(dr, pos.column), Arc::clone(style));
                }
                return;
            }
            for r in r1..=r2 {
                let dr = (i64::from(r) + drow) as u32;
                let has_row = src.rows.contains_key(&r);
                let base = src.rows.get(&r).unwrap_or(&src.default);
                let interned = self.intern((**base).clone());
                let no_cols = self.cols.is_empty();
                {
                    let rows_map = Arc::make_mut(&mut self.rows);
                    if no_cols && interned.same(&self.default) {
                        rows_map.remove(&dr);
                    } else {
                        rows_map.insert(dr, interned);
                    }
                }
                if !has_row {
                    for (&c, style) in src.cols.iter() {
                        self.set_cell_exact(Pos::new(dr, c), Arc::clone(style));
                    }
                }
            }
            for (&pos, style) in src.cells.range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS)) {
                let dr = (i64::from(pos.row) + drow) as u32;
                self.set_cell_exact(Pos::new(dr, pos.column), Arc::clone(style));
            }
            return;
        }

        // 部分矩形。
        if src.default.same(&clean)
            && src.rows.range(r1..=r2).next().is_none()
            && src.cols.range(c1..=c2).next().is_none()
        {
            for (&pos, style) in src.cells.range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS)) {
                if (c1..=c2).contains(&pos.column) {
                    let target = Pos::new(
                        (i64::from(pos.row) + drow) as u32,
                        (i64::from(pos.column) + dcol) as u32,
                    );
                    self.set_cell_exact(target, Arc::clone(style));
                }
            }
            return;
        }

        let rect_cells = u64::from(r2 - r1 + 1).saturating_mul(u64::from(c2 - c1 + 1));
        if rect_cells <= 100_000 {
            for r in r1..=r2 {
                for c in c1..=c2 {
                    let style = src.get(Pos::new(r, c));
                    if !style.same(&clean) {
                        let target =
                            Pos::new((i64::from(r) + drow) as u32, (i64::from(c) + dcol) as u32);
                        self.set_cell_exact(target, style);
                    }
                }
            }
            return;
        }

        // 巨大矩形では、列既定・行既定・セルの順に持っている要素だけを移す。
        for c in c1..=c2 {
            let base = src.cols.get(&c).unwrap_or(&src.default);
            if !base.same(&clean) {
                let dc = (i64::from(c) + dcol) as u32;
                self.apply_rect(
                    Area { first: Pos::new(dr1, dc), last: Pos::new(dr2, dc) },
                    &full_patch(base),
                );
            }
        }
        for (&r, row_style) in src.rows.range(r1..=r2) {
            let dr = (i64::from(r) + drow) as u32;
            for c in c1..=c2 {
                let dc = (i64::from(c) + dcol) as u32;
                self.set_cell_exact(Pos::new(dr, dc), Arc::clone(row_style));
            }
        }
        for (&pos, style) in src.cells.range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS)) {
            if (c1..=c2).contains(&pos.column) {
                let target = Pos::new(
                    (i64::from(pos.row) + drow) as u32,
                    (i64::from(pos.column) + dcol) as u32,
                );
                self.set_cell_exact(target, Arc::clone(style));
            }
        }
        let _ = (dc1, dc2);
    }

    fn intern(&mut self, style: CellStyle) -> Arc<CellStyle> {
        if style.same(&self.default) {
            return Arc::clone(&self.default);
        }
        let key = style.hash_key();
        let pool = Arc::make_mut(&mut self.pool);
        let bucket = pool.entry(key).or_default();
        let mut found = None;
        bucket.retain(|weak| match weak.upgrade() {
            Some(arc) => {
                if found.is_none() && arc.same(&style) {
                    found = Some(arc);
                }
                true
            }
            None => false,
        });
        if let Some(existing) = found {
            return existing;
        }
        let arc = Arc::new(style);
        bucket.push(Arc::downgrade(&arc));
        arc
    }

    fn patch_arc(&mut self, base: &Arc<CellStyle>, patch: &StylePatch) -> Arc<CellStyle> {
        let next = patch.apply_to(base);
        if next.same(base) { Arc::clone(base) } else { self.intern(next) }
    }

    fn fallback(&self, at: Pos) -> &Arc<CellStyle> {
        self.rows.get(&at.row).or_else(|| self.cols.get(&at.column)).unwrap_or(&self.default)
    }

    fn apply_all(&mut self, patch: &StylePatch) {
        let new_default = patch.apply_to(&self.default);
        self.default = Arc::new(new_default);
        let col_keys: Vec<(u32, Arc<CellStyle>)> =
            self.cols.iter().map(|(c, s)| (*c, Arc::clone(s))).collect();
        let mut new_cols = BTreeMap::new();
        for (col, style) in col_keys {
            let next = self.patch_arc(&style, patch);
            if !next.same(&self.default) {
                new_cols.insert(col, next);
            }
        }
        self.cols = Arc::new(new_cols);

        let row_keys: Vec<(u32, Arc<CellStyle>)> =
            self.rows.iter().map(|(r, s)| (*r, Arc::clone(s))).collect();
        let mut new_rows = BTreeMap::new();
        let no_cols = self.cols.is_empty();
        for (row, style) in row_keys {
            let next = self.patch_arc(&style, patch);
            if !no_cols || !next.same(&self.default) {
                new_rows.insert(row, next);
            }
        }
        self.rows = Arc::new(new_rows);

        let cell_keys: Vec<(Pos, Arc<CellStyle>)> =
            self.cells.iter().map(|(p, s)| (*p, Arc::clone(s))).collect();
        let mut new_cells = BTreeMap::new();
        for (pos, style) in cell_keys {
            let next = self.patch_arc(&style, patch);
            if !next.same(self.fallback(pos)) {
                new_cells.insert(pos, next);
            }
        }
        self.cells = Arc::new(new_cells);
    }

    fn apply_rows(&mut self, r1: u32, r2: u32, patch: &StylePatch) {
        let span = r2 - r1 + 1;
        let outside = MAX_ROWS - span;
        // 見出し行を除く全行（2:1048576）のような広い範囲は、外側を先に固定して残りを一括更新する。
        if outside <= COMPLEMENT_LIMIT && outside < span {
            let complement = (1..r1).chain(r2 + 1..=MAX_ROWS);
            self.freeze_rows(complement);
            let old_default = Arc::clone(&self.default);
            self.default = Arc::new(patch.apply_to(&old_default));

            let col_items: Vec<(u32, Arc<CellStyle>)> =
                self.cols.iter().map(|(c, s)| (*c, Arc::clone(s))).collect();
            let mut new_cols = BTreeMap::new();
            for (col, style) in col_items {
                let next = self.patch_arc(&style, patch);
                if !next.same(&self.default) {
                    new_cols.insert(col, next);
                }
            }
            self.cols = Arc::new(new_cols);

            let row_items: Vec<(u32, Arc<CellStyle>)> =
                self.rows.iter().map(|(r, s)| (*r, Arc::clone(s))).collect();
            let mut new_rows = BTreeMap::new();
            for (row, style) in row_items {
                let next =
                    if (r1..=r2).contains(&row) { self.patch_arc(&style, patch) } else { style };
                new_rows.insert(row, next);
            }
            self.rows = Arc::new(new_rows);

            let cell_items: Vec<(Pos, Arc<CellStyle>)> =
                self.cells.iter().map(|(p, s)| (*p, Arc::clone(s))).collect();
            let mut new_cells = BTreeMap::new();
            for (pos, style) in cell_items {
                let next = if (r1..=r2).contains(&pos.row) {
                    self.patch_arc(&style, patch)
                } else {
                    style
                };
                if !next.same(self.fallback(pos)) {
                    new_cells.insert(pos, next);
                }
            }
            self.cells = Arc::new(new_cells);
            return;
        }

        let styled_cols: Vec<(u32, Arc<CellStyle>)> =
            self.cols.iter().map(|(c, s)| (*c, Arc::clone(s))).collect();
        let existing_cells: Vec<(Pos, Arc<CellStyle>)> = self
            .cells
            .range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS))
            .map(|(p, s)| (*p, Arc::clone(s)))
            .collect();
        let mut cell_updates = Vec::new();
        for (pos, style) in existing_cells {
            cell_updates.push((pos, self.patch_arc(&style, patch)));
        }

        let mut row_updates = Vec::with_capacity(span as usize);
        let mut intersections = Vec::new();
        for row in r1..=r2 {
            let had_row = self.rows.contains_key(&row);
            let base = self.rows.get(&row).cloned().unwrap_or_else(|| Arc::clone(&self.default));
            let next_row = self.patch_arc(&base, patch);
            if !had_row {
                // 行の書式がない場所では列の書式が効いていたので、交差するセルへ引き継ぐ。
                for (col, col_style) in &styled_cols {
                    let pos = Pos::new(row, *col);
                    if !self.cells.contains_key(&pos) {
                        let next_cell = self.patch_arc(col_style, patch);
                        if !next_cell.same(&next_row) {
                            intersections.push((pos, next_cell));
                        }
                    }
                }
            }
            row_updates.push((row, next_row));
        }

        let no_cols = self.cols.is_empty();
        let rows_map = Arc::make_mut(&mut self.rows);
        for (row, style) in row_updates {
            if no_cols && style.same(&self.default) {
                rows_map.remove(&row);
            } else {
                rows_map.insert(row, style);
            }
        }
        let cells_map = Arc::make_mut(&mut self.cells);
        for (pos, style) in cell_updates.into_iter().chain(intersections) {
            let fallback = self
                .rows
                .get(&pos.row)
                .or_else(|| self.cols.get(&pos.column))
                .unwrap_or(&self.default);
            if style.same(fallback) {
                cells_map.remove(&pos);
            } else {
                cells_map.insert(pos, style);
            }
        }
    }

    /// 指定した行の見た目が、後の `default` や `cols` の変更で変わらないよう固定する。
    fn freeze_rows(&mut self, rows: impl Iterator<Item = u32>) {
        let styled_cols: Vec<(u32, Arc<CellStyle>)> =
            self.cols.iter().map(|(c, s)| (*c, Arc::clone(s))).collect();
        let default = Arc::clone(&self.default);
        let mut new_rows = Vec::new();
        let mut new_cells = Vec::new();
        for row in rows {
            if !self.rows.contains_key(&row) {
                new_rows.push(row);
                for (col, col_style) in &styled_cols {
                    let pos = Pos::new(row, *col);
                    if !self.cells.contains_key(&pos) {
                        new_cells.push((pos, Arc::clone(col_style)));
                    }
                }
            }
        }
        let rows_map = Arc::make_mut(&mut self.rows);
        for row in new_rows {
            rows_map.insert(row, Arc::clone(&default));
        }
        let cells_map = Arc::make_mut(&mut self.cells);
        for (pos, style) in new_cells {
            cells_map.insert(pos, style);
        }
    }

    fn apply_columns(&mut self, c1: u32, c2: u32, patch: &StylePatch) {
        let styled_rows: Vec<(u32, Arc<CellStyle>)> =
            self.rows.iter().map(|(r, s)| (*r, Arc::clone(s))).collect();
        let existing_cells: Vec<(Pos, Arc<CellStyle>)> = self
            .cells
            .iter()
            .filter(|(pos, _)| (c1..=c2).contains(&pos.column))
            .map(|(p, s)| (*p, Arc::clone(s)))
            .collect();
        let mut cell_updates = Vec::with_capacity(existing_cells.len());
        for (pos, style) in existing_cells {
            cell_updates.push((pos, self.patch_arc(&style, patch)));
        }

        let mut intersections = Vec::new();
        let mut col_updates = Vec::with_capacity((c2 - c1 + 1) as usize);
        for col in c1..=c2 {
            let base = self.cols.get(&col).cloned().unwrap_or_else(|| Arc::clone(&self.default));
            let next_col = self.patch_arc(&base, patch);
            // 行の書式は列より優先されるため、交差するセルへ列の変更を反映する。
            for (row, row_style) in &styled_rows {
                let pos = Pos::new(*row, col);
                if !self.cells.contains_key(&pos) {
                    let next_cell = self.patch_arc(row_style, patch);
                    if !next_cell.same(row_style) {
                        intersections.push((pos, next_cell));
                    }
                }
            }
            col_updates.push((col, next_col));
        }

        let cols_map = Arc::make_mut(&mut self.cols);
        for (col, style) in col_updates {
            if style.same(&self.default) {
                cols_map.remove(&col);
            } else {
                cols_map.insert(col, style);
            }
        }
        let cells_map = Arc::make_mut(&mut self.cells);
        for (pos, style) in cell_updates.into_iter().chain(intersections) {
            let fallback = self
                .rows
                .get(&pos.row)
                .or_else(|| self.cols.get(&pos.column))
                .unwrap_or(&self.default);
            if style.same(fallback) {
                cells_map.remove(&pos);
            } else {
                cells_map.insert(pos, style);
            }
        }
    }

    fn apply_rect(&mut self, area: Area, patch: &StylePatch) {
        let (r1, r2) = (area.first.row, area.last.row);
        let (c1, c2) = (area.first.column, area.last.column);
        let row_span = r2 - r1 + 1;
        let outside = MAX_ROWS - row_span;
        // `A2:C1048576` のように列のほぼ全体なら、外側の行だけをセルに固定して列として塗る。
        if outside <= COMPLEMENT_LIMIT && outside < row_span {
            let mut saved = Vec::new();
            for row in (1..r1).chain(r2 + 1..=MAX_ROWS) {
                for col in c1..=c2 {
                    let pos = Pos::new(row, col);
                    if !self.cells.contains_key(&pos) {
                        saved.push((pos, self.get(pos)));
                    }
                }
            }
            let existing_cells: Vec<(Pos, Arc<CellStyle>)> = self
                .cells
                .range(Pos::new(r1, 1)..=Pos::new(r2, MAX_COLUMNS))
                .filter(|(pos, _)| (c1..=c2).contains(&pos.column))
                .map(|(p, s)| (*p, Arc::clone(s)))
                .collect();
            let mut cell_updates = Vec::with_capacity(existing_cells.len());
            for (pos, style) in existing_cells {
                cell_updates.push((pos, self.patch_arc(&style, patch)));
            }
            let styled_rows: Vec<(u32, Arc<CellStyle>)> =
                self.rows.range(r1..=r2).map(|(r, s)| (*r, Arc::clone(s))).collect();
            let mut intersections = Vec::new();
            let mut col_updates = Vec::with_capacity((c2 - c1 + 1) as usize);
            for col in c1..=c2 {
                let base =
                    self.cols.get(&col).cloned().unwrap_or_else(|| Arc::clone(&self.default));
                col_updates.push((col, self.patch_arc(&base, patch)));
                for (row, row_style) in &styled_rows {
                    let pos = Pos::new(*row, col);
                    if !self.cells.contains_key(&pos) {
                        let next_cell = self.patch_arc(row_style, patch);
                        if !next_cell.same(row_style) {
                            intersections.push((pos, next_cell));
                        }
                    }
                }
            }
            let cols_map = Arc::make_mut(&mut self.cols);
            for (col, style) in col_updates {
                if style.same(&self.default) {
                    cols_map.remove(&col);
                } else {
                    cols_map.insert(col, style);
                }
            }
            let cells_map = Arc::make_mut(&mut self.cells);
            for (pos, style) in saved.into_iter().chain(cell_updates).chain(intersections) {
                let fallback = self
                    .rows
                    .get(&pos.row)
                    .or_else(|| self.cols.get(&pos.column))
                    .unwrap_or(&self.default);
                if style.same(fallback) {
                    cells_map.remove(&pos);
                } else {
                    cells_map.insert(pos, style);
                }
            }
            return;
        }

        let mut updates = Vec::new();
        for row in r1..=r2 {
            for col in c1..=c2 {
                let pos = Pos::new(row, col);
                let current = self.get(pos);
                let next = self.patch_arc(&current, patch);
                updates.push((pos, next));
            }
        }
        let cells_map = Arc::make_mut(&mut self.cells);
        for (pos, style) in updates {
            let fallback = self
                .rows
                .get(&pos.row)
                .or_else(|| self.cols.get(&pos.column))
                .unwrap_or(&self.default);
            if style.same(fallback) {
                cells_map.remove(&pos);
            } else {
                cells_map.insert(pos, style);
            }
        }
    }
}

/// セルの結合を断る理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    OutOfRange,
    SingleCell,
    Overlap(Area),
}

impl fmt::Display for MergeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MergeError::OutOfRange => f.write_str("表の範囲を超えているため、結合できません"),
            MergeError::SingleCell => f.write_str("1つのセルだけでは結合できません"),
            MergeError::Overlap(existing) => {
                write!(f, "既存の結合（{existing}）と重なっているため、結合できません")
            }
        }
    }
}

impl std::error::Error for MergeError {}

/// 1シート分の結合の一覧。複製は `Arc` の参照数だけで済む。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merges {
    areas: Arc<Vec<Area>>,
}

impl Merges {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn all(&self) -> &[Area] {
        &self.areas
    }

    pub fn is_empty(&self) -> bool {
        self.areas.is_empty()
    }

    /// 結合を足す。範囲外・1セルだけ・既存の結合との重なりは理由つきで断る。
    pub fn add(&mut self, area: Area) -> Result<Area, MergeError> {
        let area = normalize_area(area).ok_or(MergeError::OutOfRange)?;
        if area.first == area.last {
            return Err(MergeError::SingleCell);
        }
        if let Some(&existing) = self.areas.iter().find(|&&other| overlaps(area, other)) {
            return Err(MergeError::Overlap(existing));
        }
        let list = Arc::make_mut(&mut self.areas);
        let at = list.partition_point(|other| (other.first, other.last) < (area.first, area.last));
        list.insert(at, area);
        Ok(area)
    }

    /// 指定した範囲と重なる結合をすべて解除し、外した結合を返す。
    pub fn remove(&mut self, area: Area) -> Vec<Area> {
        let Some(area) = normalize_area(area) else { return Vec::new() };
        if !self.areas.iter().any(|&other| overlaps(area, other)) {
            return Vec::new();
        }
        let mut removed = Vec::new();
        let list = Arc::make_mut(&mut self.areas);
        list.retain(|&other| {
            if overlaps(area, other) {
                removed.push(other);
                false
            } else {
                true
            }
        });
        removed
    }

    /// 指定したセルを含む結合を返す。
    pub fn find(&self, at: Pos) -> Option<Area> {
        if !at.is_valid() {
            return None;
        }
        self.areas.iter().copied().find(|area| area.contains(at))
    }

    /// 指定した範囲と重なる結合をすべて返す。
    pub fn intersecting(&self, area: Area) -> Vec<Area> {
        let Some(area) = normalize_area(area) else { return Vec::new() };
        self.areas.iter().copied().filter(|&other| overlaps(area, other)).collect()
    }

    /// 行または列の挿入に合わせて結合を動かす。
    pub fn insert_lines(&mut self, axis: Axis, at: u32, count: u32) {
        let limit = axis.limit();
        if at == 0 || count == 0 || at > limit || self.areas.is_empty() {
            return;
        }
        let mut moved = Vec::with_capacity(self.areas.len());
        for &area in self.areas.iter() {
            let Some(next) = shift_area_insert(area, axis, at, count) else { continue };
            if next.first != next.last {
                moved.push(next);
            }
        }
        moved.sort_by_key(|a| (a.first, a.last));
        self.areas = Arc::new(moved);
    }

    /// 行または列の削除に合わせて結合を縮める。1セルに縮んだ結合は消す。
    pub fn delete_lines(&mut self, axis: Axis, at: u32, count: u32) {
        let limit = axis.limit();
        if at == 0 || count == 0 || at > limit || self.areas.is_empty() {
            return;
        }
        let count = count.min(limit - at + 1);
        let mut moved = Vec::with_capacity(self.areas.len());
        for &area in self.areas.iter() {
            let Some(next) = shift_area_delete(area, axis, at, count) else { continue };
            if next.first != next.last {
                moved.push(next);
            }
        }
        moved.sort_by_key(|a| (a.first, a.last));
        self.areas = Arc::new(moved);
    }
}

fn full_patch(style: &CellStyle) -> StylePatch {
    StylePatch {
        font_name: Some(Arc::clone(&style.font_name)),
        font_size: Some(style.font_size),
        bold: Some(style.bold),
        italic: Some(style.italic),
        underline: Some(style.underline),
        strikethrough: Some(style.strikethrough),
        text_color: Some(style.text_color),
        fill: Some(style.fill),
        border_top: Some(style.borders.top),
        border_bottom: Some(style.borders.bottom),
        border_left: Some(style.borders.left),
        border_right: Some(style.borders.right),
        horizontal: Some(style.horizontal),
        vertical: Some(style.vertical),
        wrap: Some(style.wrap),
        indent: Some(style.indent),
    }
}

pub(crate) fn normalize_area(area: Area) -> Option<Area> {
    let first =
        Pos::new(area.first.row.min(area.last.row), area.first.column.min(area.last.column));
    let last = Pos::new(area.first.row.max(area.last.row), area.first.column.max(area.last.column));
    (first.is_valid() && last.is_valid()).then_some(Area { first, last })
}

pub(crate) fn overlaps(a: Area, b: Area) -> bool {
    a.first.row <= b.last.row
        && b.first.row <= a.last.row
        && a.first.column <= b.last.column
        && b.first.column <= a.last.column
}

fn shift_span_insert(start: u32, end: u32, at: u32, count: u32, limit: u32) -> Option<(u32, u32)> {
    let start = if start >= at { start.saturating_add(count) } else { start };
    let end = if end >= at { end.saturating_add(count) } else { end };
    (start <= limit).then(|| (start, end.min(limit)))
}

fn shift_span_delete(start: u32, end: u32, at: u32, count: u32) -> Option<(u32, u32)> {
    let last = at.saturating_add(count).saturating_sub(1);
    let start = if start < at {
        start
    } else if start > last {
        start - count
    } else {
        at
    };
    let end = if end < at {
        end
    } else if end > last {
        end - count
    } else {
        at.checked_sub(1)?
    };
    (start <= end).then_some((start, end))
}

fn shift_area_insert(area: Area, axis: Axis, at: u32, count: u32) -> Option<Area> {
    let limit = axis.limit();
    match axis {
        Axis::Rows => {
            let (r1, r2) = shift_span_insert(area.first.row, area.last.row, at, count, limit)?;
            Some(Area {
                first: Pos::new(r1, area.first.column),
                last: Pos::new(r2, area.last.column),
            })
        }
        Axis::Columns => {
            let (c1, c2) =
                shift_span_insert(area.first.column, area.last.column, at, count, limit)?;
            Some(Area { first: Pos::new(area.first.row, c1), last: Pos::new(area.last.row, c2) })
        }
    }
}

fn shift_area_delete(area: Area, axis: Axis, at: u32, count: u32) -> Option<Area> {
    match axis {
        Axis::Rows => {
            let (r1, r2) = shift_span_delete(area.first.row, area.last.row, at, count)?;
            Some(Area {
                first: Pos::new(r1, area.first.column),
                last: Pos::new(r2, area.last.column),
            })
        }
        Axis::Columns => {
            let (c1, c2) = shift_span_delete(area.first.column, area.last.column, at, count)?;
            Some(Area { first: Pos::new(area.first.row, c1), last: Pos::new(area.last.row, c2) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    #[test]
    fn default_style_and_patch() {
        let base = CellStyle::default();
        assert_eq!(base.font_name.as_ref(), DEFAULT_FONT);
        assert_eq!(base.font_size, 11.0);
        assert!(!base.bold && !base.italic && !base.underline && !base.strikethrough);
        assert_eq!(base.text_color, None);
        assert_eq!(base.fill, None);
        assert_eq!(base.horizontal, Horizontal::General);
        assert_eq!(base.vertical, Vertical::Bottom);
        assert!(!base.wrap && base.indent == 0);

        let patch = StylePatch {
            bold: Some(true),
            font_size: Some(14.5),
            text_color: Some(Some(Color::new(10, 20, 30))),
            fill: Some(Some(Color::WHITE)),
            horizontal: Some(Horizontal::CenterAcross),
            indent: Some(255),
            ..Default::default()
        };
        assert!(!patch.is_empty());
        let styled = base.patched(&patch);
        assert!(styled.bold);
        assert_eq!(styled.font_size, 14.5);
        assert_eq!(styled.text_color, Some(Color::new(10, 20, 30)));
        assert_eq!(styled.fill, Some(Color::WHITE));
        assert_eq!(styled.horizontal, Horizontal::CenterAcross);
        assert_eq!(styled.indent, MAX_INDENT);

        // NaN や 0 以下を当てても壊れない。
        let bad = StylePatch {
            font_size: Some(f32::NAN),
            fill: Some(None),
            text_color: Some(None),
            ..Default::default()
        };
        let reset = styled.patched(&bad);
        assert_eq!(reset.font_size, 14.5);
        assert_eq!(reset.fill, None);
        assert_eq!(reset.text_color, None);
    }

    #[test]
    fn row_column_intersection_and_arc_sharing() {
        let mut sheet = StyleSheet::new();
        assert!(sheet.is_empty());

        // 列に太字 → 行に斜体：交差する A2 は両方を持つ。
        sheet.apply(area("A:A"), &StylePatch { bold: Some(true), ..Default::default() });
        sheet.apply(area("2:2"), &StylePatch { italic: Some(true), ..Default::default() });
        assert!(sheet.get(pos("A1")).bold && !sheet.get(pos("A1")).italic);
        assert!(sheet.get(pos("A2")).bold && sheet.get(pos("A2")).italic);
        assert!(!sheet.get(pos("B2")).bold && sheet.get(pos("B2")).italic);
        assert!(sheet.get(pos("A1048576")).bold);

        // さらに列 B に下線：行 2 と交差する B2 は斜体と下線の両方を持つ。
        sheet.apply(area("B:B"), &StylePatch { underline: Some(true), ..Default::default() });
        assert!(sheet.get(pos("B2")).italic && sheet.get(pos("B2")).underline);
        assert!(!sheet.get(pos("B1")).italic && sheet.get(pos("B1")).underline);

        // 同じ書式は Arc を共有する。
        let mut shared = StyleSheet::new();
        let bold = StylePatch { bold: Some(true), ..Default::default() };
        shared.apply(area("B2"), &bold);
        shared.apply(area("C3"), &bold);
        assert!(Arc::ptr_eq(&shared.get(pos("B2")), &shared.get(pos("C3"))));

        // 複製しても独立しており、元の書式は変わらない。
        let before = shared.clone();
        shared.apply(area("B2"), &StylePatch { bold: Some(false), ..Default::default() });
        assert!(before.get(pos("B2")).bold);
        assert!(!shared.get(pos("B2")).bold);
    }

    #[test]
    fn large_ranges_and_reversed_area() {
        let mut sheet = StyleSheet::new();
        sheet.apply(area("A:A"), &StylePatch { italic: Some(true), ..Default::default() });
        // 見出し行を除く全行（2:1048576）。
        sheet.apply(
            Area { first: Pos::new(MAX_ROWS, MAX_COLUMNS), last: Pos::new(2, 1) },
            &StylePatch { bold: Some(true), ..Default::default() },
        );
        assert!(sheet.get(pos("A1")).italic && !sheet.get(pos("A1")).bold);
        assert!(!sheet.get(pos("B1")).bold);
        assert!(sheet.get(pos("A2")).italic && sheet.get(pos("A2")).bold);
        assert!(sheet.get(pos("XFD1048576")).bold);

        // 部分列のほぼ全体（B2:C1048576）。
        sheet.apply(
            Area { first: Pos::new(2, 2), last: Pos::new(MAX_ROWS, 3) },
            &StylePatch { underline: Some(true), ..Default::default() },
        );
        assert!(!sheet.get(pos("B1")).underline);
        assert!(sheet.get(pos("B2")).underline);
        assert!(sheet.get(pos("C1048576")).underline);
        assert!(!sheet.get(pos("D2")).underline);

        // シート全体。
        sheet.apply(
            Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, MAX_COLUMNS) },
            &StylePatch { font_size: Some(12.0), ..Default::default() },
        );
        assert_eq!(sheet.default_style().font_size, 12.0);
        assert_eq!(sheet.get(pos("A1")).font_size, 12.0);
        assert_eq!(sheet.get(pos("C1048576")).font_size, 12.0);

        // 範囲外でも panic しない。
        assert_eq!(sheet.get(Pos::new(0, 0)), sheet.default_style());
        sheet.apply(
            Area::cell(Pos::new(0, 1)),
            &StylePatch { bold: Some(true), ..Default::default() },
        );
    }

    #[test]
    fn outer_and_grid_borders() {
        let mut sheet = StyleSheet::new();
        let thin = Border::new(BorderKind::Thin, Some(Color::BLACK));
        let thick = Border::new(BorderKind::Thick, Some(Color::new(255, 0, 0)));
        sheet.set_grid_borders(area("B2:D4"), thin);
        sheet.set_outer_border(area("B2:D4"), thick);

        let top_left = sheet.get(pos("B2")).borders;
        assert_eq!(top_left.top, thick);
        assert_eq!(top_left.left, thick);
        assert_eq!(top_left.bottom, thin);
        assert_eq!(top_left.right, thin);

        let center = sheet.get(pos("C3")).borders;
        assert_eq!(center, Borders { top: thin, bottom: thin, left: thin, right: thin });

        let bottom_right = sheet.get(pos("D4")).borders;
        assert_eq!(bottom_right.bottom, thick);
        assert_eq!(bottom_right.right, thick);
        assert_eq!(bottom_right.top, thin);
        assert_eq!(bottom_right.left, thin);
    }

    #[test]
    fn style_sheet_insert_and_delete_lines() {
        let mut sheet = StyleSheet::new();
        let red = Some(Some(Color::new(200, 0, 0)));
        sheet.apply(area("2:2"), &StylePatch { bold: Some(true), ..Default::default() });
        sheet.apply(area("B2"), &StylePatch { fill: red, ..Default::default() });

        // 3行目に2行挿入 → 手前の2行目の書式（行・セル両方）を引き継ぐ。
        sheet.insert_lines(Axis::Rows, 3, 2);
        for r in 2..=4 {
            assert!(sheet.get(Pos::new(r, 1)).bold, "row {r}");
            assert_eq!(sheet.get(Pos::new(r, 2)).fill, Some(Color::new(200, 0, 0)), "row {r}");
        }
        assert!(!sheet.get(Pos::new(5, 1)).bold);

        // 1行目に挿入しても panic せず、2行目以降が下にずれる。
        sheet.insert_lines(Axis::Rows, 1, 1);
        assert!(!sheet.get(pos("A1")).bold);
        assert!(sheet.get(pos("A3")).bold);

        // 列の挿入も手前の列を引き継ぐ。
        sheet.apply(area("B:B"), &StylePatch { italic: Some(true), ..Default::default() });
        sheet.insert_lines(Axis::Columns, 3, 1);
        assert!(sheet.get(pos("C1")).italic);

        // 削除で詰まる。
        sheet.delete_lines(Axis::Rows, 1, 2);
        assert!(sheet.get(pos("A1")).bold);
        sheet.delete_lines(Axis::Columns, 2, 2);
        assert!(!sheet.get(pos("B1")).italic);
    }

    #[test]
    fn merges_add_remove_find_and_line_edits() {
        let mut merges = Merges::new();
        assert!(merges.is_empty());
        assert_eq!(merges.add(area("B2")), Err(MergeError::SingleCell));
        assert_eq!(merges.add(Area::cell(Pos::new(0, 1))), Err(MergeError::OutOfRange));

        // 逆向きの範囲でも正規化して追加できる。
        let added = merges.add(Area { first: pos("D3"), last: pos("B2") }).unwrap();
        assert_eq!(added, area("B2:D3"));
        assert_eq!(merges.find(pos("C2")), Some(area("B2:D3")));
        assert_eq!(merges.find(pos("A1")), None);

        // 重なりは理由つきで断る。
        let err = merges.add(area("C3:E4")).unwrap_err();
        assert_eq!(err, MergeError::Overlap(area("B2:D3")));
        assert!(err.to_string().contains("B2:D3"));

        // 範囲と交わる結合の検索。
        merges.add(area("A5:A7")).unwrap();
        assert_eq!(merges.intersecting(area("A1:B5")), vec![area("B2:D3"), area("A5:A7")]);

        // 結合の内側に行を挿入すると広がり、手前への挿入で下にずれる。
        let snapshot = merges.clone();
        merges.insert_lines(Axis::Rows, 3, 2);
        assert_eq!(merges.all(), &[area("B2:D5"), area("A7:A9")]);
        assert_eq!(snapshot.all(), &[area("B2:D3"), area("A5:A7")]);

        // 1セルに縮んだ結合は消え、2セル以上残る結合は縮んで残る。
        merges.delete_lines(Axis::Rows, 8, 2);
        assert_eq!(merges.all(), &[area("B2:D5")]);
        merges.delete_lines(Axis::Rows, 3, 3);
        assert_eq!(merges.all(), &[area("B2:D2")]);
        merges.delete_lines(Axis::Columns, 2, 2);
        assert!(merges.is_empty());

        // 解除。
        merges.add(area("A1:B2")).unwrap();
        assert_eq!(merges.remove(area("B2")), vec![area("A1:B2")]);
        assert!(merges.is_empty());
    }
}
