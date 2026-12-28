//! 表の描画（canvas）。見える行と列だけを描き、表自体は不透明にする。
//! 裏で保存中のときも、直前に見えていた内容と保留中の入力を描き続ける。

use std::collections::BTreeMap;

use gpui::{
    App, BorderStyle, Bounds, ContentMask, ElementInputHandler, Entity, FocusHandle, Font,
    FontWeight, Pixels, TextAlign, TextRun, Window, fill, outline, point, px, size,
};
use table_editor_core::address::{Pos, column_name};
use table_editor_core::{Area, Book};

use crate::grid::document::{CachedCell, CellKind, Selection, VisibleCache};
use crate::grid::geometry::{
    COL_HEADER_HEIGHT, FILL_HANDLE_SIZE, ROW_HEADER_WIDTH, SCROLLBAR_SIZE, ScrollState, SheetSizes,
    VisibleSpan, scroll_extent, scrollbar_thumb,
};
use crate::input::TextInput;
use crate::theme::{Theme, alpha};

const BODY_FONT: &str = "Yu Gothic UI";
const CELL_FONT_SIZE: f32 = 13.5;
const HEADER_FONT_SIZE: f32 = 12.;

/// 1フレームで表を描くのに必要な情報（見える範囲に限定して参照する）。
pub struct PaintContext<'a> {
    pub doc_id: u64,
    pub book: Option<&'a Book>,
    pub sheet: usize,
    pub selection: Selection,
    pub scroll: ScrollState,
    pub sizes: &'a SheetSizes,
    pub theme: Theme,
    pub fill_preview: Option<Area>,
    pub marquee: Option<Area>,
    pub dragging_vbar: bool,
    pub dragging_hbar: bool,
    pub is_editing_in_cell: bool,
    pub grid_focus: &'a FocusHandle,
    pub cell_input: &'a Entity<TextInput>,
    pub pending: &'a BTreeMap<Pos, String>,
}

/// 表全体を描く。見えているセルだけを処理するため、10万行以上でも一定時間で終わる。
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
    let content_bounds = Bounds::new(
        point(px(origin_x + ROW_HEADER_WIDTH), px(origin_y + COL_HEADER_HEIGHT)),
        size(px(content_w), px(content_h)),
    );

    // 1. 表の下地（不透明。ガラスは使わない）。
    window.paint_quad(fill(bounds, theme.card));

    let cols = ctx.sizes.visible_cols(ctx.scroll.x, content_w);
    let rows = ctx.sizes.visible_rows(ctx.scroll.y, content_h);
    let sel_area = ctx.selection.area();

    // Book のロックが取れたら直前キャッシュを更新し、保存中でも同じ見た目を描けるようにする。
    if let Some(book) = ctx.book {
        cache.update_from_book(
            ctx.doc_id,
            ctx.sheet,
            book,
            rows.first..=rows.last,
            cols.first..=cols.last,
        );
    }

    let body_font =
        Font { family: BODY_FONT.into(), weight: FontWeight::NORMAL, ..Default::default() };

    // 2. セル領域（クリップして描画）。
    window.with_content_mask(Some(ContentMask { bounds: content_bounds }), |window| {
        paint_grid_lines(
            origin_x, origin_y, content_w, content_h, &cols, &rows, ctx.sizes, theme, window,
        );

        let cached_cells = cache.matches(ctx.doc_id, ctx.sheet).then_some(&cache.cells);
        paint_visible_cells(
            cached_cells,
            ctx.pending,
            origin_x,
            origin_y,
            &cols,
            &rows,
            ctx.sizes,
            theme,
            &body_font,
            window,
            cx,
        );

        paint_selection(
            origin_x,
            origin_y,
            ctx.sizes,
            ctx.scroll,
            ctx.selection,
            sel_area,
            ctx.fill_preview,
            ctx.marquee,
            ctx.is_editing_in_cell,
            theme,
            window,
        );
    });

    // 3. 列見出し・行見出し・左上の全選択ボタン。
    paint_headers(
        origin_x, origin_y, content_w, content_h, &cols, &rows, sel_area, ctx.sizes, theme,
        &body_font, window, cx,
    );

    // 4. 縦横のスクロールバー。
    let (used_rows, used_cols) = if let Some(book) = ctx.book {
        book.size(ctx.sheet)
    } else if cache.matches(ctx.doc_id, ctx.sheet) {
        (cache.used_rows, cache.used_cols)
    } else {
        (1, 1)
    };
    let (max_x, max_y) = scroll_extent(
        ctx.sizes,
        used_rows,
        used_cols,
        ctx.selection.active,
        ctx.scroll,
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
        let rect = ctx.sizes.cell_rect(ctx.selection.active, ctx.scroll);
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

#[allow(clippy::too_many_arguments)]
fn paint_grid_lines(
    origin_x: f32,
    origin_y: f32,
    content_w: f32,
    content_h: f32,
    cols: &VisibleSpan,
    rows: &VisibleSpan,
    sizes: &SheetSizes,
    theme: Theme,
    window: &mut Window,
) {
    let mut x = origin_x + ROW_HEADER_WIDTH + cols.start_offset;
    for col in cols.first..=cols.last {
        x += sizes.col_width(col);
        let line = Bounds::new(
            point(px(x - 1.), px(origin_y + COL_HEADER_HEIGHT)),
            size(px(1.), px(content_h)),
        );
        window.paint_quad(fill(line, theme.line));
    }
    let mut y = origin_y + COL_HEADER_HEIGHT + rows.start_offset;
    for row in rows.first..=rows.last {
        y += sizes.row_height(row);
        let line = Bounds::new(
            point(px(origin_x + ROW_HEADER_WIDTH), px(y - 1.)),
            size(px(content_w), px(1.)),
        );
        window.paint_quad(fill(line, theme.line));
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_visible_cells(
    cached: Option<&BTreeMap<Pos, CachedCell>>,
    pending: &BTreeMap<Pos, String>,
    origin_x: f32,
    origin_y: f32,
    cols: &VisibleSpan,
    rows: &VisibleSpan,
    sizes: &SheetSizes,
    theme: Theme,
    font: &Font,
    window: &mut Window,
    cx: &mut App,
) {
    if cached.is_none_or(BTreeMap::is_empty) && pending.is_empty() {
        return;
    }

    let mut y = origin_y + COL_HEADER_HEIGHT + rows.start_offset;
    for row in rows.first..=rows.last {
        let h = sizes.row_height(row);
        let mut x = origin_x + ROW_HEADER_WIDTH + cols.start_offset;
        for col in cols.first..=cols.last {
            let w = sizes.col_width(col);
            let pos = Pos::new(row, col);
            let drawn: Option<(&str, CellKind)> = if let Some(text) = pending.get(&pos) {
                (!text.is_empty()).then_some((text.as_str(), CellKind::Text))
            } else {
                cached.and_then(|map| map.get(&pos)).map(|c| (c.text.as_str(), c.kind))
            };
            if let Some((raw, kind)) = drawn {
                // `shape_line` は改行を含むとデバッグ時に止まるため、1行表示用に空白へ替える。
                let text = if raw.contains(['\r', '\n']) {
                    raw.replace(['\r', '\n'], " ")
                } else {
                    raw.to_owned()
                };
                let color = match kind {
                    CellKind::Error => theme.danger,
                    _ => theme.text,
                };
                let run = TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line =
                    window.text_system().shape_line(text.into(), px(CELL_FONT_SIZE), &[run], None);
                let cell_bounds = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
                let pad = 6.;
                let text_w = line.width.as_f32();
                // 数値は右寄せ、文字は左寄せ、真偽値とエラーは中央。
                let tx = match kind {
                    CellKind::Number => (x + w - pad - text_w).max(x + 2.),
                    CellKind::Bool | CellKind::Error => x + ((w - text_w) * 0.5).max(2.),
                    CellKind::Text => x + pad,
                };
                let ty = y + ((h - 18.) * 0.5).max(1.);
                window.with_content_mask(Some(ContentMask { bounds: cell_bounds }), |window| {
                    let _ = line.paint(
                        point(px(tx), px(ty)),
                        px(18.),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                });
            }
            x += w;
        }
        y += h;
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_selection(
    origin_x: f32,
    origin_y: f32,
    sizes: &SheetSizes,
    scroll: ScrollState,
    selection: Selection,
    sel_area: Area,
    fill_preview: Option<Area>,
    marquee: Option<Area>,
    is_editing_in_cell: bool,
    theme: Theme,
    window: &mut Window,
) {
    let sel_rect = sizes.area_rect(sel_area, scroll);
    let sel_bounds = Bounds::new(
        point(px(origin_x + sel_rect.x), px(origin_y + sel_rect.y)),
        size(px(sel_rect.width.max(1.)), px(sel_rect.height.max(1.))),
    );

    if sel_area.first != sel_area.last {
        window.paint_quad(fill(sel_bounds, theme.selection));
    }

    let mut border = outline(sel_bounds, theme.accent, BorderStyle::Solid);
    border.border_widths = px(1.5).into();
    window.paint_quad(border);

    let active_rect = sizes.cell_rect(selection.active, scroll);
    let active_bounds = Bounds::new(
        point(px(origin_x + active_rect.x), px(origin_y + active_rect.y)),
        size(px(active_rect.width), px(active_rect.height)),
    );
    if sel_area.first != sel_area.last {
        window.paint_quad(fill(active_bounds, alpha(theme.card, 0.72)));
    }
    let mut active_border = outline(active_bounds, theme.accent, BorderStyle::Solid);
    active_border.border_widths = px(2.).into();
    window.paint_quad(active_border);

    if !is_editing_in_cell {
        let half = FILL_HANDLE_SIZE * 0.5;
        let handle = Bounds::new(
            point(px(origin_x + sel_rect.right() - half), px(origin_y + sel_rect.bottom() - half)),
            size(px(FILL_HANDLE_SIZE), px(FILL_HANDLE_SIZE)),
        );
        let mut quad = fill(handle, theme.accent);
        quad.border_widths = px(1.).into();
        quad.border_color = theme.card.into();
        window.paint_quad(quad);
    }

    if let Some(preview) = fill_preview {
        let r = sizes.area_rect(preview, scroll);
        let b = Bounds::new(
            point(px(origin_x + r.x), px(origin_y + r.y)),
            size(px(r.width.max(1.)), px(r.height.max(1.))),
        );
        let mut q = outline(b, theme.accent, BorderStyle::Dashed);
        q.border_widths = px(1.5).into();
        window.paint_quad(q);
    }

    if let Some(copy_area) = marquee {
        let r = sizes.area_rect(copy_area, scroll);
        let b = Bounds::new(
            point(px(origin_x + r.x), px(origin_y + r.y)),
            size(px(r.width.max(1.)), px(r.height.max(1.))),
        );
        let mut q = outline(b, theme.accent, BorderStyle::Dashed);
        q.border_widths = px(1.5).into();
        window.paint_quad(q);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_headers(
    origin_x: f32,
    origin_y: f32,
    content_w: f32,
    content_h: f32,
    cols: &VisibleSpan,
    rows: &VisibleSpan,
    sel_area: Area,
    sizes: &SheetSizes,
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
    window.with_content_mask(Some(ContentMask { bounds: col_bar }), |window| {
        let mut x = origin_x + ROW_HEADER_WIDTH + cols.start_offset;
        for col in cols.first..=cols.last {
            let w = sizes.col_width(col);
            let selected = col >= sel_area.first.column && col <= sel_area.last.column;
            if selected {
                let bg =
                    Bounds::new(point(px(x), px(origin_y)), size(px(w), px(COL_HEADER_HEIGHT)));
                window.paint_quad(fill(bg, theme.ink(0.08)));
            }
            let sep = Bounds::new(
                point(px(x + w - 1.), px(origin_y)),
                size(px(1.), px(COL_HEADER_HEIGHT)),
            );
            window.paint_quad(fill(sep, theme.line));

            let name = column_name(col);
            let run = TextRun {
                len: name.len(),
                font: font.clone(),
                color: if selected { theme.text } else { theme.sub }.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line =
                window.text_system().shape_line(name.into(), px(HEADER_FONT_SIZE), &[run], None);
            let tx = x + ((w - line.width.as_f32()) * 0.5).max(2.);
            let ty = origin_y + ((COL_HEADER_HEIGHT - 16.) * 0.5).max(1.);
            let _ = line.paint(point(px(tx), px(ty)), px(16.), TextAlign::Left, None, window, cx);
            x += w;
        }
    });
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
    window.with_content_mask(Some(ContentMask { bounds: row_bar }), |window| {
        let mut y = origin_y + COL_HEADER_HEIGHT + rows.start_offset;
        for row in rows.first..=rows.last {
            let h = sizes.row_height(row);
            let selected = row >= sel_area.first.row && row <= sel_area.last.row;
            if selected {
                let bg = Bounds::new(point(px(origin_x), px(y)), size(px(ROW_HEADER_WIDTH), px(h)));
                window.paint_quad(fill(bg, theme.ink(0.08)));
            }
            let sep = Bounds::new(
                point(px(origin_x), px(y + h - 1.)),
                size(px(ROW_HEADER_WIDTH), px(1.)),
            );
            window.paint_quad(fill(sep, theme.line));

            let label = row.to_string();
            let run = TextRun {
                len: label.len(),
                font: font.clone(),
                color: if selected { theme.text } else { theme.sub }.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line =
                window.text_system().shape_line(label.into(), px(HEADER_FONT_SIZE), &[run], None);
            let tx = origin_x + ((ROW_HEADER_WIDTH - line.width.as_f32()) * 0.5).max(2.);
            let ty = y + ((h - 16.) * 0.5).max(1.);
            let _ = line.paint(point(px(tx), px(ty)), px(16.), TextAlign::Left, None, window, cx);
            y += h;
        }
    });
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
