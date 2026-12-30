//! 表の描画（canvas）。見える行と列だけを描き、表自体は不透明にする。
//! 書式・結合・フィルターで隠れた行・枠の固定・選択範囲内で中央・###・テキストはみ出しを描く。

use std::collections::BTreeMap;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, ElementInputHandler, Entity, FocusHandle, Font,
    FontWeight, PathBuilder, Pixels, Rgba, StrikethroughStyle, TextAlign, TextRun, UnderlineStyle,
    Window, fill, outline, point, px, size,
};
use table_editor_core::address::{Pos, column_name};
use table_editor_core::condition::Bar;
use table_editor_core::style::{Border, BorderKind, CellStyle, Color, Horizontal, Vertical};
use table_editor_core::{Area, Book, Frozen};

use crate::grid::document::{CellKind, Selection, VisibleCache, style_color};
use crate::grid::geometry::{
    COL_HEADER_HEIGHT, ColLayoutItem, FILL_HANDLE_SIZE, FILTER_BUTTON_SIZE, HiddenIndex,
    ROW_HEADER_WIDTH, RowLayoutItem, SCROLLBAR_SIZE, ScrollState, SheetSizes, scroll_extent_view,
    scrollbar_thumb,
};
use crate::grid::pointing::Frame;
use crate::grid::style_ui::{
    center_across_span, font_size_px, overflow_hashes, readable_text_on, resolve_cell_text_color,
    rounded_to_fit, text_spill_last_col,
};
use crate::grid::wrap::{cell_font, line_height, text_width, wrap_with_font};
use crate::input::TextInput;
use crate::theme::{Theme, alpha};
use crate::widgets::glyph;

const BODY_FONT: &str = "Yu Gothic UI";
const HEADER_FONT_SIZE: f32 = 12.;

/// 1フレームで表を描くのに必要な情報（見える範囲に限定して参照する）。
pub struct PaintContext<'a> {
    pub doc_id: u64,
    pub book: Option<&'a Book>,
    pub sheet: usize,
    pub selection: Selection,
    pub scroll: ScrollState,
    pub sizes: &'a SheetSizes,
    pub hidden: &'a HiddenIndex,
    pub theme: Theme,
    pub fill_preview: Option<Area>,
    /// 打っている数式の参照。
    pub frames: &'a [Frame],
    /// 数式のあるシートを離れているので、選んだセルを見せない。
    pub is_peeking: bool,
    pub marquee: Option<Area>,
    pub find_matches: &'a [Pos],
    pub dragging_vbar: bool,
    pub dragging_hbar: bool,
    pub is_editing_in_cell: bool,
    pub grid_focus: &'a FocusHandle,
    pub cell_input: &'a Entity<TextInput>,
    pub pending: &'a BTreeMap<Pos, String>,
}

fn core_to_rgba(c: Color) -> Rgba {
    Rgba { r: f32::from(c.r) / 255., g: f32::from(c.g) / 255., b: f32::from(c.b) / 255., a: 1.0 }
}

fn rgba_to_core(c: Rgba) -> Color {
    Color::new(
        (c.r.clamp(0., 1.) * 255.).round() as u8,
        (c.g.clamp(0., 1.) * 255.).round() as u8,
        (c.b.clamp(0., 1.) * 255.).round() as u8,
    )
}

/// 表全体を描く。見えているセルだけを処理するため、10万行以上でも一定時間で終わる。
/// コメントのあるセルの印の大きさ。
const NOTE_MARK: f32 = 7.;

pub fn paint_grid(
    bounds: Bounds<Pixels>,
    ctx: &PaintContext<'_>,
    cache: &mut VisibleCache,
    window: &mut Window,
    cx: &mut App,
) {
    let theme = ctx.theme;
    let total_w = bounds.size.width.as_f32();
    let total_h = bounds.size.height.as_f32();
    if total_w <= ROW_HEADER_WIDTH || total_h <= COL_HEADER_HEIGHT {
        return;
    }

    let content_w = (total_w - ROW_HEADER_WIDTH - SCROLLBAR_SIZE).max(0.);
    let content_h = (total_h - COL_HEADER_HEIGHT - SCROLLBAR_SIZE).max(0.);
    let origin_x = bounds.origin.x.as_f32();
    let origin_y = bounds.origin.y.as_f32();

    // 1. 表の下地（不透明。ガラスは使わない）。
    window.paint_quad(fill(bounds, theme.card));

    let frozen = ctx.book.map(|b| b.frozen(ctx.sheet)).unwrap_or_else(|| {
        if cache.matches(ctx.doc_id, ctx.sheet) { cache.frozen } else { Frozen::default() }
    });

    let (fcols, fw) = ctx.sizes.frozen_cols_layout(frozen, content_w);
    let (frows, fh) = ctx.sizes.frozen_rows_layout(frozen, ctx.hidden, content_h);
    let scroll_w = (content_w - fw).max(0.);
    let scroll_h = (content_h - fh).max(0.);
    let scols = ctx.sizes.scroll_cols_layout(frozen, ctx.scroll.x, scroll_w);
    let srows = ctx.sizes.scroll_rows_layout(frozen, ctx.scroll.y, scroll_h, ctx.hidden);

    // Book のロックが取れたら直前キャッシュを更新する（版と表示行列が同じなら再構築しない）。
    if let Some(book) = ctx.book {
        let mut all_rows: Vec<u32> = Vec::with_capacity(frows.len() + srows.len());
        all_rows.extend(frows.iter().map(|r| r.row));
        all_rows.extend(srows.iter().map(|r| r.row));
        let mut all_cols: Vec<u32> = Vec::with_capacity(fcols.len() + scols.len());
        all_cols.extend(fcols.iter().map(|c| c.col));
        all_cols.extend(scols.iter().map(|c| c.col));
        cache.update_for_lists(ctx.doc_id, ctx.sheet, book, &all_rows, &all_cols);
    }

    let sel_area = ctx.selection.area();
    let active_cache = cache.matches(ctx.doc_id, ctx.sheet).then_some(&*cache);
    let body_font =
        Font { family: BODY_FONT.into(), weight: FontWeight::NORMAL, ..Default::default() };

    // 2. 最大4つのペインを描く（右下→左下→右上→左上の順で重ねる）。
    #[allow(clippy::type_complexity)]
    let panes: [(&[ColLayoutItem], &[RowLayoutItem], f32, f32, f32, f32, bool, bool); 4] = [
        (
            &scols,
            &srows,
            origin_x + ROW_HEADER_WIDTH + fw,
            origin_y + COL_HEADER_HEIGHT + fh,
            scroll_w,
            scroll_h,
            false,
            false,
        ),
        (
            &fcols,
            &srows,
            origin_x + ROW_HEADER_WIDTH,
            origin_y + COL_HEADER_HEIGHT + fh,
            fw,
            scroll_h,
            true,
            false,
        ),
        (
            &scols,
            &frows,
            origin_x + ROW_HEADER_WIDTH + fw,
            origin_y + COL_HEADER_HEIGHT,
            scroll_w,
            fh,
            false,
            true,
        ),
        (
            &fcols,
            &frows,
            origin_x + ROW_HEADER_WIDTH,
            origin_y + COL_HEADER_HEIGHT,
            fw,
            fh,
            true,
            true,
        ),
    ];

    for (cols, rows, px_x, px_y, pw, ph, is_frozen_col, is_frozen_row) in panes {
        if pw <= 0. || ph <= 0. || cols.is_empty() || rows.is_empty() {
            continue;
        }
        let pane_bounds = Bounds::new(point(px(px_x), px(px_y)), size(px(pw), px(ph)));
        window.with_content_mask(Some(ContentMask { bounds: pane_bounds }), |window| {
            paint_pane(
                PaneGeometry {
                    origin_x: px_x,
                    origin_y: px_y,
                    width: pw,
                    height: ph,
                    cols,
                    rows,
                    is_frozen_col,
                    is_frozen_row,
                    frozen,
                },
                ctx,
                active_cache,
                sel_area,
                window,
                cx,
            );
        });
    }

    // 枠の固定の境界線。
    let freeze_line_color = theme.ink(0.30);
    if fw > 0. {
        window.paint_quad(fill(
            Bounds::new(
                point(px(origin_x + ROW_HEADER_WIDTH + fw - 1.), px(origin_y)),
                size(px(2.), px(COL_HEADER_HEIGHT + content_h)),
            ),
            freeze_line_color,
        ));
    }
    if fh > 0. {
        window.paint_quad(fill(
            Bounds::new(
                point(px(origin_x), px(origin_y + COL_HEADER_HEIGHT + fh - 1.)),
                size(px(ROW_HEADER_WIDTH + content_w), px(2.)),
            ),
            freeze_line_color,
        ));
    }

    // 3. 列見出し・行見出し・左上の全選択ボタン。
    paint_headers(
        origin_x, origin_y, content_w, content_h, fw, fh, &fcols, &scols, &frows, &srows, sel_area,
        theme, &body_font, window, cx,
    );

    // 4. 縦横のスクロールバー。
    let (used_rows, used_cols) = if let Some(book) = ctx.book {
        book.size(ctx.sheet)
    } else if cache.matches(ctx.doc_id, ctx.sheet) {
        (cache.used_rows, cache.used_cols)
    } else {
        (1, 1)
    };
    let (max_x, max_y) = scroll_extent_view(
        ctx.sizes,
        used_rows,
        used_cols,
        ctx.selection.active,
        ctx.scroll,
        frozen,
        ctx.hidden,
        content_w,
        content_h,
    );
    paint_scrollbars(
        origin_x,
        origin_y,
        content_w,
        content_h,
        max_x,
        max_y,
        ctx.scroll,
        ctx.dragging_vbar,
        ctx.dragging_hbar,
        theme,
        window,
    );

    // 5. 未編集の選択状態でも IME を受け取れるように、選択セルの座標で入力窓口を登録する（P11）。
    if !ctx.is_editing_in_cell {
        let rect = ctx
            .sizes
            .cell_rect_view(
                ctx.selection.active,
                ctx.scroll,
                frozen,
                ctx.hidden,
                content_w,
                content_h,
            )
            .unwrap_or_else(|| ctx.sizes.cell_rect(ctx.selection.active, ctx.scroll));
        let cell_bounds = Bounds::new(
            point(
                px((origin_x + rect.x)
                    .clamp(origin_x + ROW_HEADER_WIDTH, origin_x + ROW_HEADER_WIDTH + content_w)),
                px((origin_y + rect.y)
                    .clamp(origin_y + COL_HEADER_HEIGHT, origin_y + COL_HEADER_HEIGHT + content_h)),
            ),
            size(px(rect.width.max(40.)), px(rect.height.max(20.))),
        );
        window.handle_input(
            ctx.grid_focus,
            ElementInputHandler::new(cell_bounds, ctx.cell_input.clone()),
            cx,
        );
    }
}

struct PaneGeometry<'a> {
    origin_x: f32,
    origin_y: f32,
    width: f32,
    height: f32,
    cols: &'a [ColLayoutItem],
    rows: &'a [RowLayoutItem],
    is_frozen_col: bool,
    is_frozen_row: bool,
    frozen: Frozen,
}

impl PaneGeometry<'_> {
    /// ペイン座標での範囲の矩形を求める（ペインの軸と無関係な範囲は `None`）。
    fn area_bounds(
        &self,
        area: Area,
        sizes: &SheetSizes,
        scroll: ScrollState,
        hidden: &HiddenIndex,
    ) -> Option<Bounds<Pixels>> {
        let col_ok = if self.is_frozen_col {
            area.first.column <= self.frozen.columns
        } else {
            area.last.column > self.frozen.columns
        };
        let row_ok = if self.is_frozen_row {
            area.first.row <= self.frozen.rows
        } else {
            area.last.row > self.frozen.rows
        };
        if !col_ok || !row_ok {
            return None;
        }
        let col_offset_in_pane = |c: u32| -> f32 {
            if self.is_frozen_col {
                sizes.col_offset(c) as f32
            } else {
                let base = sizes.col_offset(self.frozen.columns + 1);
                (sizes.col_offset(c) - base - scroll.x) as f32
            }
        };
        let row_offset_in_pane = |r: u32| -> f32 {
            if self.is_frozen_row {
                sizes.row_offset_visible(r, hidden) as f32
            } else {
                let base = sizes.row_offset_visible(self.frozen.rows + 1, hidden);
                (sizes.row_offset_visible(r, hidden) - base - scroll.y) as f32
            }
        };

        let left = self.origin_x + col_offset_in_pane(area.first.column);
        let right = self.origin_x
            + col_offset_in_pane(area.last.column)
            + sizes.col_width(area.last.column);
        let top = self.origin_y + row_offset_in_pane(area.first.row);
        let last_row_h =
            if hidden.contains(area.last.row) { 0. } else { sizes.row_height(area.last.row) };
        let bottom = self.origin_y + row_offset_in_pane(area.last.row) + last_row_h;
        if right <= self.origin_x
            || left >= self.origin_x + self.width
            || bottom <= self.origin_y
            || top >= self.origin_y + self.height
            || bottom <= top
        {
            return None;
        }
        Some(Bounds::new(
            point(px(left), px(top)),
            size(px((right - left).max(1.)), px((bottom - top).max(1.))),
        ))
    }
}

fn paint_pane(
    pane: PaneGeometry<'_>,
    ctx: &PaintContext<'_>,
    cache: Option<&VisibleCache>,
    sel_area: Area,
    window: &mut Window,
    cx: &mut App,
) {
    let theme = ctx.theme;

    // 1. セルの塗りつぶし（グリッド線より先に塗る）。
    if let Some(cache) = cache {
        for r in pane.rows {
            for c in pane.cols {
                let pos = Pos::new(r.row, c.col);
                if let Some(fill_color) = cache.style_at(pos).fill {
                    let rect = Bounds::new(
                        point(px(pane.origin_x + c.x), px(pane.origin_y + r.y)),
                        size(px(c.width), px(r.height)),
                    );
                    window.paint_quad(fill(rect, core_to_rgba(fill_color)));
                }
                if let Some(bar) = cache.bars.get(&pos) {
                    let (x, y) = (pane.origin_x + c.x, pane.origin_y + r.y);
                    paint_data_bar(bar, x, y, c.width, r.height, theme, window);
                }
            }
        }
    }

    // 2. 検索一致セルのハイライト。
    if !ctx.find_matches.is_empty() {
        let match_bg = alpha(theme.warning, if theme.dark { 0.30 } else { 0.22 });
        for &mpos in ctx.find_matches {
            if let Some(b) = pane.area_bounds(Area::cell(mpos), ctx.sizes, ctx.scroll, ctx.hidden) {
                window.paint_quad(fill(b, match_bg));
            }
        }
    }

    // 3. グリッド線。
    for c in pane.cols {
        let line = Bounds::new(
            point(px(pane.origin_x + c.x + c.width - 1.), px(pane.origin_y)),
            size(px(1.), px(pane.height)),
        );
        window.paint_quad(fill(line, theme.line));
    }
    for r in pane.rows {
        let line = Bounds::new(
            point(px(pane.origin_x), px(pane.origin_y + r.y + r.height - 1.)),
            size(px(pane.width), px(1.)),
        );
        window.paint_quad(fill(line, theme.line));
    }

    // 4. セルの罫線と文字（結合セルに属するセルは後でまとめて描く）。
    let merges = cache.map_or(&[][..], |c| c.merges.as_slice());
    let max_vis_col = pane.cols.last().map_or(1, |c| c.col);
    let col_map: BTreeMap<u32, ColLayoutItem> = pane.cols.iter().map(|c| (c.col, *c)).collect();

    for r in pane.rows {
        for c in pane.cols {
            let pos = Pos::new(r.row, c.col);
            if merges.iter().any(|m| m.contains(pos)) {
                continue;
            }
            let style = cache.map(|ca| ca.style_at(pos));
            let cell_x = pane.origin_x + c.x;
            let cell_y = pane.origin_y + r.y;

            if let Some(st) = style {
                paint_cell_borders(cell_x, cell_y, c.width, r.height, st, theme, window);
            }

            let drawn = drawn_cell(pos, cache, ctx.pending);
            if let Some((raw, kind)) = drawn {
                let default_style = CellStyle::default();
                let st = style.map_or(&default_style, |s| s.as_ref());

                // 「選択範囲内で中央」の横幅を計算。
                let mut draw_x = cell_x;
                let mut draw_w = c.width;
                let mut effective_horiz = st.horizontal;

                if let Some(ca) = cache
                    && st.horizontal == Horizontal::CenterAcross
                {
                    if let Some((_, last_col)) = center_across_span(
                        r.row,
                        c.col,
                        max_vis_col,
                        |p| drawn_cell(p, Some(ca), ctx.pending).is_some(),
                        |p| ca.style_at(p).clone(),
                    ) {
                        if let Some(end_c) = col_map.get(&last_col) {
                            draw_w = (end_c.x + end_c.width) - c.x;
                        }
                        effective_horiz = Horizontal::Center;
                    }
                } else if let Some(ca) = cache {
                    // 文字の右隣への自動はみ出し（右隣が空セルなら広げる）。
                    let last_spill = text_spill_last_col(
                        r.row,
                        c.col,
                        max_vis_col,
                        kind,
                        st,
                        false,
                        &ca.cells,
                        ctx.pending,
                        merges,
                    );
                    if last_spill > c.col
                        && let Some(end_c) = col_map.get(&last_spill)
                    {
                        draw_w = (end_c.x + end_c.width) - c.x;
                    }
                }

                // フィルターボタンが載っているセルは右側の余白を確保する。
                let right_reserve = cache
                    .and_then(|ca| ca.filter_area)
                    .filter(|fa| {
                        r.row == fa.first.row && (fa.first.column..=fa.last.column).contains(&c.col)
                    })
                    .map_or(0., |_| FILTER_BUTTON_SIZE + 2.);
                draw_w = (draw_w - right_reserve).max(4.);
                draw_x = draw_x.min(cell_x);

                paint_cell_text(
                    raw,
                    kind,
                    cache.and_then(|ca| general_number(pos, ca, ctx.pending)),
                    st,
                    effective_horiz,
                    draw_x,
                    cell_y,
                    draw_w,
                    r.height,
                    theme,
                    window,
                    cx,
                );
            }
        }
    }

    // 5. 結合セルを1つの大きなセルとして描く（内側のグリッド線を塗りつぶして隠す）。
    if let Some(ca) = cache {
        for &merge in &ca.merges {
            let Some(rect) = pane.area_bounds(merge, ctx.sizes, ctx.scroll, ctx.hidden) else {
                continue;
            };
            let st = ca.style_at(merge.first);
            let bg = st.fill.map_or(theme.card, core_to_rgba);
            window.paint_quad(fill(rect, bg));
            if let Some(bar) = ca.bars.get(&merge.first) {
                let (x, y) = (rect.origin.x.as_f32(), rect.origin.y.as_f32());
                let (w, h) = (rect.size.width.as_f32(), rect.size.height.as_f32());
                paint_data_bar(bar, x, y, w, h, theme, window);
            }

            // 結合セルの外周罫線（上端・下端・左端・右端はそれぞれ結合の端のセルから取る）。
            let mx = rect.origin.x.as_f32();
            let my = rect.origin.y.as_f32();
            let mw = rect.size.width.as_f32();
            let mh = rect.size.height.as_f32();
            paint_border_edge(
                mx,
                my,
                mw,
                0.,
                true,
                ca.style_at(merge.first).borders.top,
                theme,
                window,
            );
            paint_border_edge(
                mx,
                my + mh,
                mw,
                0.,
                true,
                ca.style_at(merge.last).borders.bottom,
                theme,
                window,
            );
            paint_border_edge(
                mx,
                my,
                0.,
                mh,
                false,
                ca.style_at(merge.first).borders.left,
                theme,
                window,
            );
            paint_border_edge(
                mx + mw,
                my,
                0.,
                mh,
                false,
                ca.style_at(merge.last).borders.right,
                theme,
                window,
            );

            if let Some((raw, kind)) = drawn_cell(merge.first, Some(ca), ctx.pending) {
                let general = general_number(merge.first, ca, ctx.pending);
                paint_cell_text(
                    raw,
                    kind,
                    general,
                    st,
                    st.horizontal,
                    mx,
                    my,
                    mw,
                    mh,
                    theme,
                    window,
                    cx,
                );
            }
        }
    }

    // コメントのあるセルの、右上の印。
    for &at in cache.iter().flat_map(|ca| &ca.notes) {
        let merge = cache.and_then(|ca| ca.merges.iter().copied().find(|m| m.contains(at)));
        let area = merge.unwrap_or_else(|| Area::cell(at));
        if let Some(b) = pane.area_bounds(area, ctx.sizes, ctx.scroll, ctx.hidden) {
            let mut mark = PathBuilder::fill();
            mark.move_to(point(b.right() - px(NOTE_MARK), b.top()));
            mark.line_to(point(b.right(), b.top()));
            mark.line_to(point(b.right(), b.top() + px(NOTE_MARK)));
            mark.close();
            if let Ok(mark) = mark.build() {
                window.paint_path(mark, theme.accent);
            }
        }
    }

    // 6. フィルター見出し行のドロップダウンボタン。
    if let Some(ca) = cache
        && let Some(fa) = ca.filter_area
        && let Some(header_row) = pane.rows.iter().find(|r| r.row == fa.first.row)
    {
        let icon_font = Font {
            family: "Segoe Fluent Icons".into(),
            weight: FontWeight::NORMAL,
            ..Default::default()
        };
        for c in pane.cols {
            if !(fa.first.column..=fa.last.column).contains(&c.col) {
                continue;
            }
            let active = ca.filter_active_cols.contains(&c.col);
            let bx = pane.origin_x + c.x + c.width - FILTER_BUTTON_SIZE - 2.;
            let by = pane.origin_y
                + header_row.y
                + ((header_row.height - FILTER_BUTTON_SIZE) * 0.5).max(1.);
            let btn_bounds = Bounds::new(
                point(px(bx), px(by)),
                size(px(FILTER_BUTTON_SIZE), px(FILTER_BUTTON_SIZE)),
            );
            let bg = if active { alpha(theme.accent, 0.16) } else { theme.ink(0.06) };
            window.paint_quad(fill(btn_bounds, bg).corner_radii(px(4.)));

            let fg = if active { theme.accent_text } else { theme.sub };
            let glyph_str = glyph::DOWN;
            let run = TextRun {
                len: glyph_str.len(),
                font: icon_font.clone(),
                color: fg.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(glyph_str.into(), px(9.), &[run], None);
            let tx = bx + ((FILTER_BUTTON_SIZE - line.width.as_f32()) * 0.5).max(1.);
            let ty = by + ((FILTER_BUTTON_SIZE - 11.) * 0.5).max(1.);
            let _ = line.paint(point(px(tx), px(ty)), px(11.), TextAlign::Left, None, window, cx);
        }
    }

    // 7. 選択範囲・アクティブセル・フィルつまみ・プレビュー・コピー枠。
    let active_area = cache
        .and_then(|ca| ca.merges.iter().copied().find(|m| m.contains(ctx.selection.active)))
        .unwrap_or_else(|| Area::cell(ctx.selection.active));
    let active_bounds = pane.area_bounds(active_area, ctx.sizes, ctx.scroll, ctx.hidden);
    let sel_bounds = pane.area_bounds(sel_area, ctx.sizes, ctx.scroll, ctx.hidden);
    if let Some(sel_bounds) = sel_bounds.filter(|_| !ctx.is_peeking) {
        if sel_area != active_area {
            // アクティブセルは塗らずに残す。上から塗り直すと、文字まで薄くなる。
            for part in around(sel_bounds, active_bounds) {
                window.paint_quad(fill(part, theme.selection));
            }
        }
        let mut border = outline(sel_bounds, theme.accent, BorderStyle::Solid);
        border.border_widths = px(1.5).into();
        window.paint_quad(border);

        if !ctx.is_editing_in_cell {
            let half = FILL_HANDLE_SIZE * 0.5;
            let handle = Bounds::new(
                point(sel_bounds.right() - px(half), sel_bounds.bottom() - px(half)),
                size(px(FILL_HANDLE_SIZE), px(FILL_HANDLE_SIZE)),
            );
            let mut quad = fill(handle, theme.accent);
            quad.border_widths = px(1.).into();
            quad.border_color = theme.card.into();
            window.paint_quad(quad);
        }
    }

    if let Some(active_bounds) = active_bounds.filter(|_| !ctx.is_peeking) {
        let mut active_border = outline(active_bounds, theme.accent, BorderStyle::Solid);
        active_border.border_widths = px(2.).into();
        window.paint_quad(active_border);
    }

    paint_frames(&pane, ctx, window);

    if let Some(preview) = ctx.fill_preview
        && let Some(b) = pane.area_bounds(preview, ctx.sizes, ctx.scroll, ctx.hidden)
    {
        let mut q = outline(b, theme.accent, BorderStyle::Dashed);
        q.border_widths = px(1.5).into();
        window.paint_quad(q);
    }

    if let Some(copy_area) = ctx.marquee
        && let Some(b) = pane.area_bounds(copy_area, ctx.sizes, ctx.scroll, ctx.hidden)
    {
        let mut q = outline(b, theme.accent, BorderStyle::Dashed);
        q.border_widths = px(1.5).into();
        window.paint_quad(q);
    }
}

/// 数式の参照の枠。薄い塗り、縁、四隅のつまみ。
fn paint_frames(pane: &PaneGeometry<'_>, ctx: &PaintContext<'_>, window: &mut Window) {
    for (index, frame) in ctx.frames.iter().enumerate() {
        let area = frame.area();
        // 同じ範囲は同じ色なので、1回だけ描く。強調するものは残す。
        let again = ctx.frames[..index].iter().any(|before| before.area() == area);
        if again && !frame.strong {
            continue;
        }
        let Some(bounds) = pane.area_bounds(area, ctx.sizes, ctx.scroll, ctx.hidden) else {
            continue;
        };
        let color = ctx.theme.refs[frame.color % ctx.theme.refs.len()];
        window.paint_quad(fill(bounds, alpha(color, if frame.strong { 0.2 } else { 0.09 })));
        let mut border = outline(bounds, color, BorderStyle::Solid);
        border.border_widths = px(if frame.strong { 3. } else { 2. }).into();
        window.paint_quad(border);
        for x in [bounds.left(), bounds.right()] {
            for y in [bounds.top(), bounds.bottom()] {
                let half = px(3.);
                let corner = Bounds::new(point(x - half, y - half), size(half * 2., half * 2.));
                window.paint_quad(fill(corner, color));
            }
        }
    }
}

/// `outer` から `hole` を除いた、重ならない四角。
fn around(outer: Bounds<Pixels>, hole: Option<Bounds<Pixels>>) -> Vec<Bounds<Pixels>> {
    let Some(hole) = hole.map(|hole| hole.intersect(&outer)).filter(|hole| !hole.is_empty()) else {
        return vec![outer];
    };
    let part =
        |left, top, right, bottom| Bounds::from_corners(point(left, top), point(right, bottom));
    [
        part(outer.left(), outer.top(), outer.right(), hole.top()),
        part(outer.left(), hole.bottom(), outer.right(), outer.bottom()),
        part(outer.left(), hole.top(), hole.left(), hole.bottom()),
        part(hole.right(), hole.top(), outer.right(), hole.bottom()),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect()
}

/// 条件付き書式のデータバー。数字が読めるように、色を薄める。
fn paint_data_bar(
    bar: &Bar,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    theme: Theme,
    window: &mut Window,
) {
    // 罫線にかからないように、内側に描く。
    let (x, y) = (x + 2., y + 2.);
    let (width, height) = ((width - 5.).max(0.), (height - 5.).max(0.));
    let color = alpha(core_to_rgba(style_color(bar.color)), if theme.dark { 0.55 } else { 0.6 });
    let body = Bounds::new(
        point(px(x + width * bar.start as f32), px(y)),
        size(px(width * bar.length as f32), px(height)),
    );
    window.paint_quad(fill(body, color));
    if bar.axis > 0. && bar.axis < 1. {
        let axis = point(px(x + width * bar.axis as f32), px(y));
        window.paint_quad(fill(Bounds::new(axis, size(px(1.), px(height))), theme.ink(0.35)));
    }
}

fn drawn_cell<'a>(
    pos: Pos,
    cache: Option<&'a VisibleCache>,
    pending: &'a BTreeMap<Pos, String>,
) -> Option<(&'a str, CellKind)> {
    if let Some(text) = pending.get(&pos) {
        return (!text.is_empty()).then_some((text.as_str(), CellKind::Text));
    }
    cache.and_then(|ca| ca.cells.get(&pos)).map(|c| (c.text.as_str(), c.kind))
}

/// 表示形式のない数。まだ入れていない入力には使わない。
fn general_number(pos: Pos, cache: &VisibleCache, pending: &BTreeMap<Pos, String>) -> Option<f64> {
    if pending.contains_key(&pos) { None } else { cache.cells.get(&pos)?.general }
}

#[allow(clippy::too_many_arguments)]
fn paint_cell_text(
    raw: &str,
    kind: CellKind,
    general: Option<f64>,
    style: &CellStyle,
    effective_horiz: Horizontal,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    theme: Theme,
    window: &mut Window,
    cx: &mut App,
) {
    let font_px = font_size_px(style.font_size);
    let line_h = line_height(font_px);
    let font = cell_font(style);
    let ink_core =
        resolve_cell_text_color(style, kind, rgba_to_core(theme.text), rgba_to_core(theme.danger));
    let ink_core = if style.fill.is_none() && style.text_color.is_some() {
        readable_text_on(ink_core, rgba_to_core(theme.card))
    } else {
        ink_core
    };
    let ink = core_to_rgba(ink_core);
    let underline = style.underline.then(|| UnderlineStyle {
        thickness: px(1.),
        color: Some(ink.into()),
        wavy: false,
    });
    let strikethrough = style
        .strikethrough
        .then(|| StrikethroughStyle { thickness: px(1.), color: Some(ink.into()) });

    let pad = 6.0f32;
    let indent_px = f32::from(style.indent) * 8.0;
    let avail_w = text_width(w, style);
    let cell_bounds = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));

    let make_run = |len: usize| TextRun {
        len,
        font: font.clone(),
        color: ink.into(),
        background_color: None,
        underline,
        strikethrough,
    };

    let horiz = match effective_horiz {
        Horizontal::General => match kind {
            CellKind::Number => Horizontal::Right,
            CellKind::Bool | CellKind::Error => Horizontal::Center,
            CellKind::Text => Horizontal::Left,
        },
        other => other,
    };

    if style.wrap {
        let lines = wrap_with_font(raw, avail_w, &font, font_px, window);
        let total_text_h = (lines.len() as f32) * line_h;
        let start_y = match style.vertical {
            Vertical::Top => y + 2.,
            Vertical::Center => y + ((h - total_text_h) * 0.5).max(1.),
            Vertical::Bottom => y + (h - total_text_h - 2.).max(1.),
        };
        window.with_content_mask(Some(ContentMask { bounds: cell_bounds }), |window| {
            for (idx, line) in lines.into_iter().enumerate() {
                let piece = raw[line].trim_end().to_owned();
                if piece.is_empty() {
                    continue;
                }
                let ly = start_y + (idx as f32) * line_h;
                if ly > y + h {
                    break;
                }
                let run = make_run(piece.len());
                let shaped =
                    window.text_system().shape_line(piece.into(), px(font_px), &[run], None);
                let tw = shaped.width.as_f32();
                let tx = match horiz {
                    Horizontal::Right => (x + w - pad - indent_px - tw).max(x + 2.),
                    Horizontal::Center | Horizontal::CenterAcross => x + ((w - tw) * 0.5).max(2.),
                    Horizontal::Left | Horizontal::General => x + pad + indent_px,
                };
                let _ = shaped.paint(
                    point(px(tx), px(ly)),
                    px(line_h),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        });
        return;
    }

    // 1行表示（改行は空白に置換して shape_line の制約を守る）。
    let single =
        if raw.contains(['\r', '\n']) { raw.replace(['\r', '\n'], " ") } else { raw.to_owned() };
    let run = make_run(single.len());
    let mut shaped = window.text_system().shape_line(single.into(), px(font_px), &[run], None);
    let mut tw = shaped.width.as_f32();

    // 小数を丸めれば入る数は、丸めて見せる。
    if tw > avail_w + 0.5
        && let Some(number) = general
    {
        let width = |text: &str| {
            let run = make_run(text.len());
            let system = window.text_system();
            system.shape_line(text.to_owned().into(), px(font_px), &[run], None).width.as_f32()
        };
        if let Some(text) = rounded_to_fit(number, |text| width(text) <= avail_w + 0.5) {
            let run = make_run(text.len());
            shaped = window.text_system().shape_line(text.into(), px(font_px), &[run], None);
            tw = shaped.width.as_f32();
        }
    }

    // 数値・日付が列幅に収まらないときは ### を表示する。
    if kind == CellKind::Number && tw > avail_w + 0.5 {
        let hash_run = make_run(1);
        let hash_w = window
            .text_system()
            .shape_line("#".into(), px(font_px), &[hash_run], None)
            .width
            .as_f32();
        if let Some(hashes) = overflow_hashes(kind, false, tw, avail_w, hash_w) {
            let hrun = make_run(hashes.len());
            shaped = window.text_system().shape_line(hashes.into(), px(font_px), &[hrun], None);
            tw = shaped.width.as_f32();
        }
    }

    let tx = match horiz {
        Horizontal::Right => (x + w - pad - indent_px - tw).max(x + 2.),
        Horizontal::Center | Horizontal::CenterAcross => x + ((w - tw) * 0.5).max(2.),
        Horizontal::Left | Horizontal::General => x + pad + indent_px,
    };
    let ty = match style.vertical {
        Vertical::Top => y + 2.,
        Vertical::Center => y + ((h - line_h) * 0.5).max(1.),
        Vertical::Bottom => y + (h - line_h - 2.).max(1.),
    };
    window.with_content_mask(Some(ContentMask { bounds: cell_bounds }), |window| {
        let _ = shaped.paint(point(px(tx), px(ty)), px(line_h), TextAlign::Left, None, window, cx);
    });
}

fn paint_cell_borders(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    style: &CellStyle,
    theme: Theme,
    window: &mut Window,
) {
    let b = style.borders;
    if b.top.kind != BorderKind::None {
        paint_border_edge(x, y, w, 0., true, b.top, theme, window);
    }
    if b.bottom.kind != BorderKind::None {
        paint_border_edge(x, y + h, w, 0., true, b.bottom, theme, window);
    }
    if b.left.kind != BorderKind::None {
        paint_border_edge(x, y, 0., h, false, b.left, theme, window);
    }
    if b.right.kind != BorderKind::None {
        paint_border_edge(x + w, y, 0., h, false, b.right, theme, window);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_border_edge(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    horizontal: bool,
    border: Border,
    theme: Theme,
    window: &mut Window,
) {
    if border.kind == BorderKind::None {
        return;
    }
    let color: gpui::Hsla = border.color.map_or_else(
        || theme.ink(if theme.dark { 0.65 } else { 0.75 }),
        |c| core_to_rgba(c).into(),
    );

    match border.kind {
        BorderKind::None => {}
        BorderKind::Thin | BorderKind::Medium | BorderKind::Thick => {
            let thickness = match border.kind {
                BorderKind::Medium => 2.0,
                BorderKind::Thick => 3.0,
                _ => 1.0,
            };
            let bounds = if horizontal {
                Bounds::new(point(px(x), px(y - thickness * 0.5)), size(px(w), px(thickness)))
            } else {
                Bounds::new(point(px(x - thickness * 0.5), px(y)), size(px(thickness), px(h)))
            };
            window.paint_quad(fill(bounds, color));
        }
        BorderKind::Double => {
            if horizontal {
                window.paint_quad(fill(
                    Bounds::new(point(px(x), px(y - 1.5)), size(px(w), px(1.))),
                    color,
                ));
                window.paint_quad(fill(
                    Bounds::new(point(px(x), px(y + 0.5)), size(px(w), px(1.))),
                    color,
                ));
            } else {
                window.paint_quad(fill(
                    Bounds::new(point(px(x - 1.5), px(y)), size(px(1.), px(h))),
                    color,
                ));
                window.paint_quad(fill(
                    Bounds::new(point(px(x + 0.5), px(y)), size(px(1.), px(h))),
                    color,
                ));
            }
        }
        BorderKind::Dashed | BorderKind::Dotted => {
            let (dash, gap) =
                if border.kind == BorderKind::Dashed { (5.0_f32, 3.0_f32) } else { (2.0, 2.0) };
            let step = dash + gap;
            let len = if horizontal { w } else { h };
            let mut offset = 0.0f32;
            while offset < len {
                let seg = dash.min(len - offset);
                let bounds = if horizontal {
                    Bounds::new(point(px(x + offset), px(y - 0.5)), size(px(seg), px(1.)))
                } else {
                    Bounds::new(point(px(x - 0.5), px(y + offset)), size(px(1.), px(seg)))
                };
                window.paint_quad(fill(bounds, color));
                offset += step;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_headers(
    origin_x: f32,
    origin_y: f32,
    content_w: f32,
    content_h: f32,
    fw: f32,
    fh: f32,
    fcols: &[ColLayoutItem],
    scols: &[ColLayoutItem],
    frows: &[RowLayoutItem],
    srows: &[RowLayoutItem],
    sel_area: Area,
    theme: Theme,
    font: &Font,
    window: &mut Window,
    cx: &mut App,
) {
    let col_bar = Bounds::new(
        point(px(origin_x + ROW_HEADER_WIDTH), px(origin_y)),
        size(px(content_w), px(COL_HEADER_HEIGHT)),
    );
    window.paint_quad(fill(col_bar, theme.base));

    let paint_col_band = |items: &[ColLayoutItem],
                          band_x: f32,
                          band_w: f32,
                          window: &mut Window,
                          cx: &mut App| {
        if band_w <= 0. || items.is_empty() {
            return;
        }
        let mask =
            Bounds::new(point(px(band_x), px(origin_y)), size(px(band_w), px(COL_HEADER_HEIGHT)));
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            for item in items {
                let x = band_x + item.x;
                let w = item.width;
                let selected =
                    item.col >= sel_area.first.column && item.col <= sel_area.last.column;
                if selected {
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(origin_y)), size(px(w), px(COL_HEADER_HEIGHT))),
                        theme.ink(0.08),
                    ));
                }
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(x + w - 1.), px(origin_y)),
                        size(px(1.), px(COL_HEADER_HEIGHT)),
                    ),
                    theme.line,
                ));
                let name = column_name(item.col);
                let run = TextRun {
                    len: name.len(),
                    font: font.clone(),
                    color: if selected { theme.text } else { theme.sub }.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(
                    name.into(),
                    px(HEADER_FONT_SIZE),
                    &[run],
                    None,
                );
                let tx = x + ((w - line.width.as_f32()) * 0.5).max(2.);
                let ty = origin_y + ((COL_HEADER_HEIGHT - 16.) * 0.5).max(1.);
                let _ =
                    line.paint(point(px(tx), px(ty)), px(16.), TextAlign::Left, None, window, cx);
            }
        });
    };

    paint_col_band(scols, origin_x + ROW_HEADER_WIDTH + fw, (content_w - fw).max(0.), window, cx);
    paint_col_band(fcols, origin_x + ROW_HEADER_WIDTH, fw, window, cx);

    window.paint_quad(fill(
        Bounds::new(
            point(px(origin_x), px(origin_y + COL_HEADER_HEIGHT - 1.)),
            size(px(ROW_HEADER_WIDTH + content_w), px(1.)),
        ),
        theme.line,
    ));

    let row_bar = Bounds::new(
        point(px(origin_x), px(origin_y + COL_HEADER_HEIGHT)),
        size(px(ROW_HEADER_WIDTH), px(content_h)),
    );
    window.paint_quad(fill(row_bar, theme.base));

    let paint_row_band = |items: &[RowLayoutItem],
                          band_y: f32,
                          band_h: f32,
                          window: &mut Window,
                          cx: &mut App| {
        if band_h <= 0. || items.is_empty() {
            return;
        }
        let mask =
            Bounds::new(point(px(origin_x), px(band_y)), size(px(ROW_HEADER_WIDTH), px(band_h)));
        window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
            let mut prev_row: Option<u32> = None;
            for item in items {
                let y = band_y + item.y;
                let h = item.height;
                let selected = item.row >= sel_area.first.row && item.row <= sel_area.last.row;
                if selected {
                    window.paint_quad(fill(
                        Bounds::new(point(px(origin_x), px(y)), size(px(ROW_HEADER_WIDTH), px(h))),
                        theme.ink(0.08),
                    ));
                }
                // フィルターで隠れた行がある境目を細い強調線で示す。
                if let Some(prev) = prev_row
                    && item.row > prev + 1
                {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(px(origin_x + 4.), px(y - 1.)),
                            size(px(ROW_HEADER_WIDTH - 8.), px(2.)),
                        ),
                        alpha(theme.accent, 0.7),
                    ));
                }
                prev_row = Some(item.row);

                window.paint_quad(fill(
                    Bounds::new(
                        point(px(origin_x), px(y + h - 1.)),
                        size(px(ROW_HEADER_WIDTH), px(1.)),
                    ),
                    theme.line,
                ));
                let label = item.row.to_string();
                let run = TextRun {
                    len: label.len(),
                    font: font.clone(),
                    color: if selected { theme.text } else { theme.sub }.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(
                    label.into(),
                    px(HEADER_FONT_SIZE),
                    &[run],
                    None,
                );
                let tx = origin_x + ((ROW_HEADER_WIDTH - line.width.as_f32()) * 0.5).max(2.);
                let ty = y + ((h - 16.) * 0.5).max(1.);
                let _ =
                    line.paint(point(px(tx), px(ty)), px(16.), TextAlign::Left, None, window, cx);
            }
        });
    };

    paint_row_band(srows, origin_y + COL_HEADER_HEIGHT + fh, (content_h - fh).max(0.), window, cx);
    paint_row_band(frows, origin_y + COL_HEADER_HEIGHT, fh, window, cx);

    window.paint_quad(fill(
        Bounds::new(
            point(px(origin_x + ROW_HEADER_WIDTH - 1.), px(origin_y)),
            size(px(1.), px(COL_HEADER_HEIGHT + content_h)),
        ),
        theme.line,
    ));

    let corner = Bounds::new(
        point(px(origin_x), px(origin_y)),
        size(px(ROW_HEADER_WIDTH - 1.), px(COL_HEADER_HEIGHT - 1.)),
    );
    window.paint_quad(fill(corner, theme.base));
}

#[allow(clippy::too_many_arguments)]
fn paint_scrollbars(
    origin_x: f32,
    origin_y: f32,
    content_w: f32,
    content_h: f32,
    max_x: f64,
    max_y: f64,
    scroll: ScrollState,
    dragging_vbar: bool,
    dragging_hbar: bool,
    theme: Theme,
    window: &mut Window,
) {
    let vbar_x = origin_x + ROW_HEADER_WIDTH + content_w;
    let hbar_y = origin_y + COL_HEADER_HEIGHT + content_h;

    let v_track = Bounds::new(
        point(px(vbar_x), px(origin_y + COL_HEADER_HEIGHT)),
        size(px(SCROLLBAR_SIZE), px(content_h)),
    );
    window.paint_quad(fill(v_track, theme.base));
    let (vy, vh) = scrollbar_thumb(content_h, content_h, max_y, scroll.y);
    let v_thumb = Bounds::new(
        point(px(vbar_x + 2.), px(origin_y + COL_HEADER_HEIGHT + vy + 1.)),
        size(px(SCROLLBAR_SIZE - 4.), px((vh - 2.).max(16.))),
    );
    let v_color = theme.ink(if dragging_vbar { 0.36 } else { 0.20 });
    window.paint_quad(fill(v_thumb, v_color).corner_radii(px(4.)));

    let h_track = Bounds::new(
        point(px(origin_x + ROW_HEADER_WIDTH), px(hbar_y)),
        size(px(content_w), px(SCROLLBAR_SIZE)),
    );
    window.paint_quad(fill(h_track, theme.base));
    let (hx, hw) = scrollbar_thumb(content_w, content_w, max_x, scroll.x);
    let h_thumb = Bounds::new(
        point(px(origin_x + ROW_HEADER_WIDTH + hx + 1.), px(hbar_y + 2.)),
        size(px((hw - 2.).max(16.)), px(SCROLLBAR_SIZE - 4.)),
    );
    let h_color = theme.ink(if dragging_hbar { 0.36 } else { 0.20 });
    window.paint_quad(fill(h_thumb, h_color).corner_radii(px(4.)));

    let corner =
        Bounds::new(point(px(vbar_x), px(hbar_y)), size(px(SCROLLBAR_SIZE), px(SCROLLBAR_SIZE)));
    window.paint_quad(fill(corner, theme.base));
}
