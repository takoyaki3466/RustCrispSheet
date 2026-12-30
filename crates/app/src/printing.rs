//! 印刷する紙の組み立て（Q1）。見本とプリンターは、ここで作った同じ命令を使う。

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{App, Bounds, Pixels, Window, WindowAppearance, font, point, px, size};
use rust_crisp_sheet_core::address::{MAX_COLUMNS, MAX_ROWS, Pos, column_name};
use rust_crisp_sheet_core::chart::Placement;
use rust_crisp_sheet_core::figure::Body;
use rust_crisp_sheet_core::print::{INCH, Lines, Page, Piece, PrintSetup, layout, sections};
use rust_crisp_sheet_core::style::Horizontal;
use rust_crisp_sheet_core::{Area, Book, Value};

use crate::charts;
use crate::grid::document::VisibleCache;
use crate::grid::geometry::{COL_HEADER_HEIGHT, ColLayoutItem, ROW_HEADER_WIDTH, RowLayoutItem};
use crate::grid::paint::{CellFrame, paint_contents, paint_fills};
use crate::grid::style_ui::font_size_px;
use crate::pen::{Look, Mark, Pen};
use crate::settings::ThemeMode;
use crate::theme::Theme;
use crate::{figures, imaging};

/// はみ出す文字を調べる行の数。大きな表で、画面を待たせないため。
const SPILL_ROWS: u32 = 50_000;

/// 印刷する範囲。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Sheet,
    Selection,
    Book,
}

/// 1枚の紙に描くもの。
#[derive(Clone, Debug)]
pub struct Paper {
    pub sheet: usize,
    pub page: Page,
    pub scale: f32,
    pub setup: Arc<PrintSetup>,
}

/// 最後の列の文字が右へはみ出していれば、その先の列まで。長さは、文字の数から見積もる。
fn spilled(book: &Book, sheet: usize, rows: u32, column: u32) -> u32 {
    let (sizes, styles) = (book.sizes(sheet), book.style(sheet));
    let mut widest = 0f32;
    if column == 0 {
        return column;
    }
    for row in 1..=rows.min(SPILL_ROWS) {
        let at = Pos::new(row, column);
        let Value::Text(text) = book.value(sheet, at) else { continue };
        let style = styles.get(at);
        let to_left = matches!(style.horizontal, Horizontal::General | Horizontal::Left);
        if !style.wrap && to_left && book.merges(sheet).find(at).is_none() {
            let letters: f32 = text.chars().map(|c| if c.is_ascii() { 0.56 } else { 1. }).sum();
            widest = widest.max(letters * font_size_px(style.font_size) + 12.);
        }
    }
    let mut last = column;
    let mut left = widest - sizes.col_width(column);
    while left > 0. && last < column + 30 && last < MAX_COLUMNS {
        last += 1;
        left -= sizes.col_width(last);
    }
    last
}

/// 紙に出すものがある範囲。値、テーブル、グラフ、画像と図形まで。
fn extent(book: &Book, sheet: usize) -> Option<Area> {
    let (mut rows, mut columns) = book.size(sheet);
    // 罫線か塗りのあるセルと、結合したセルも出す。
    let blank = rust_crisp_sheet_core::style::Borders::default();
    for (at, style) in book.style(sheet).cell_styles() {
        if style.fill.is_some() || style.borders != blank {
            (rows, columns) = (rows.max(at.row), columns.max(at.column));
        }
    }
    for area in book.merges(sheet).all() {
        if area.first.row <= rows && area.first.column <= columns {
            (rows, columns) = (rows.max(area.last.row), columns.max(area.last.column));
        }
    }
    for table in book.tables(sheet) {
        rows = rows.max(table.area.last.row);
        columns = columns.max(table.area.last.column);
    }
    for pivot in book.pivots(sheet) {
        rows = rows.max(pivot.area.last.row);
        columns = columns.max(pivot.area.last.column);
    }
    let (sizes, hidden) = (book.sizes(sheet), book.hidden_rows(sheet));
    let charts = book.charts().iter().map(|entry| &entry.chart).filter(|c| c.sheet == sheet);
    let figures = book.figures(sheet).iter().map(|figure| &figure.placement);
    for place in charts.map(|chart| &chart.placement).chain(figures) {
        let mut left = place.offset_x + place.width;
        let mut column = place.anchor.column;
        while left > sizes.col_width(column) && column < place.anchor.column + 200 {
            left -= sizes.col_width(column);
            column += 1;
        }
        let mut left = place.offset_y + place.height;
        let mut row = place.anchor.row;
        let height = |row: u32| if hidden.contains(&row) { 0. } else { sizes.row_height(row) };
        while left > height(row) && row < MAX_ROWS {
            left -= height(row);
            row += 1;
        }
        (rows, columns) = (rows.max(row), columns.max(column));
    }
    (rows > 0 && columns > 0).then(|| Area { first: Pos::new(1, 1), last: Pos::new(rows, columns) })
}

/// 紙に割り付ける。`setup` は、いまのシートにだけ使う、まだ確定していない設定。
pub fn plan(
    book: &Book,
    what: What,
    now: usize,
    selection: Area,
    setup: &Arc<PrintSetup>,
) -> Vec<Paper> {
    let sheets = match what {
        What::Book => 0..book.sheet_names().count(),
        _ => now..now + 1,
    };
    let mut papers = Vec::new();
    for sheet in sheets {
        let setup = if sheet == now { setup.clone() } else { Arc::new(book.print(sheet).clone()) };
        let Some(all) = extent(book, sheet) else { continue };
        let areas = match what {
            What::Selection => {
                // 列や行の全体を選んでいても、中身のある所まで。
                let last = Pos::new(
                    selection.last.row.min(all.last.row.max(selection.first.row)),
                    selection.last.column.min(all.last.column.max(selection.first.column)),
                );
                vec![Area { first: selection.first, last }]
            }
            _ if setup.areas.is_empty() => vec![all],
            // 列や行の全体を指す範囲は、中身のある所までにする。
            _ => setup
                .areas
                .iter()
                .map(|area| {
                    let mut last = area.last;
                    if last.row == MAX_ROWS {
                        last.row = all.last.row.max(area.first.row);
                    }
                    if last.column == MAX_COLUMNS {
                        last.column = all.last.column.max(area.first.column);
                    }
                    Area { first: area.first, last }
                })
                .collect(),
        };
        let (sizes, hidden) = (book.sizes(sheet), book.hidden_rows(sheet));
        let lines = Lines {
            width: &|column| sizes.col_width(column),
            height: &|row| if hidden.contains(&row) { 0. } else { sizes.row_height(row) },
            headings: (ROW_HEADER_WIDTH, COL_HEADER_HEIGHT),
        };
        let mut done = layout(&setup, &areas, &lines);
        // 右へはみ出す文字は、紙が増えない所まで足す。
        if areas == [all] && setup.areas.is_empty() {
            let (mut kept, mut over) =
                (all.last.column, spilled(book, sheet, all.last.row, all.last.column) + 1);
            while over - kept > 1 {
                let column = kept + (over - kept) / 2;
                let wider = Area { last: Pos::new(all.last.row, column), ..all };
                let next = layout(&setup, &[wider], &lines);
                if next.pages.len() == done.pages.len() && next.scale == done.scale {
                    (kept, done) = (column, next);
                } else {
                    over = column;
                }
            }
        }
        papers.extend(done.pages.into_iter().map(|page| Paper {
            sheet,
            page,
            scale: done.scale,
            setup: setup.clone(),
        }));
    }
    papers
}

/// 紙の上下に出すもの。
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub file: String,
    pub date: String,
    pub time: String,
}

/// 紙を描く。書体の幅を測るので、画面のスレッドで使う。
#[derive(Default)]
pub struct Painter {
    cache: VisibleCache,
    facts: Facts,
}

impl Painter {
    pub fn new(facts: Facts) -> Self {
        Self { facts, ..Self::default() }
    }

    pub fn draw(
        &mut self,
        book: &Book,
        papers: &[Paper],
        index: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Mark> {
        let Some(paper) = papers.get(index) else { return Vec::new() };
        let mut marks = Vec::new();
        self.body(book, paper, &mut Pen::record(&mut marks, window, cx));
        let body = body_place(book, paper);
        let mut marks: Vec<Mark> =
            marks.iter().map(|mark| mark.moved(body.origin, paper.scale)).collect();
        // 余白へはみ出したものは描かない。
        for mark in &mut marks {
            mark.clip = Some(mark.clip.map_or(body, |clip| clip.intersect(&body)));
        }
        self.edges(book, papers, index, &mut Pen::record(&mut marks, window, cx));
        marks
    }

    /// 表。倍率を掛ける前の大きさで、左上を原点にして描く。
    fn body(&mut self, book: &Book, paper: &Paper, pen: &mut Pen) {
        let Paper { sheet, page, setup, .. } = paper;
        let theme = Theme::new(ThemeMode::Light, WindowAppearance::Light);
        let (rows, cols) = items(book, paper);
        let row_numbers: Vec<u32> = rows.iter().map(|item| item.row).collect();
        let col_numbers: Vec<u32> = cols.iter().map(|item| item.col).collect();
        self.cache.update_for_lists(1, *sheet, book, &row_numbers, &col_numbers);
        let (left, top) = headings(setup);
        let place = |area: Area| area_place(book, *sheet, area, &rows, &cols, (left, top));
        let pending = BTreeMap::new();
        let frame = CellFrame {
            x: left,
            y: top,
            cols: &cols,
            rows: &rows,
            cache: Some(&self.cache),
            pending: &pending,
            place: &place,
            filter_buttons: false,
            theme,
        };
        paint_fills(&frame, pen);
        let (width, height) = extent_of(&rows, &cols);
        let gray = gpui::rgb(0xb8b8b8);
        let mut rule = |x: f32, y: f32, w: f32, h: f32| {
            pen.fill(Bounds::new(point(px(x), px(y)), size(px(w), px(h))), gray);
        };
        if setup.gridlines || setup.headings {
            let (across, down) = if setup.gridlines { (width, height) } else { (0., 0.) };
            for x in cols.iter().map(|c| c.x + c.width).chain([0.]) {
                rule(left + x - 0.5, 0., 1., top + down);
            }
            for y in rows.iter().map(|r| r.y + r.height).chain([0.]) {
                rule(0., top + y - 0.5, left + across, 1.);
            }
        }
        paint_contents(&frame, pen);
        if setup.gridlines {
            // 結合したセルの塗りが、周りの目盛り線を消している。
            for area in self.cache.merges.iter() {
                let Some(bounds) = place(*area) else { continue };
                let style = self.cache.style_at(area.first);
                if style.fill.is_some() || style.borders != Default::default() {
                    continue;
                }
                let (x, y) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
                let (w, h) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
                for (x, y, w, h) in
                    [(x, y, w, 1.), (x, y + h, w, 1.), (x, y, 1., h), (x + w, y, 1., h)]
                {
                    let line = Bounds::new(point(px(x - 0.5), px(y - 0.5)), size(px(w), px(h)));
                    pen.fill(line, gray);
                }
            }
        }
        if setup.headings {
            let look = Look::new(font("Yu Gothic UI"), 12., theme.sub);
            let mut label = |text: String, x: f32, y: f32, w: f32, h: f32| {
                let line = pen.line(&text, &look);
                let at = point(px(x + (w - line.width()) / 2.), px(y));
                pen.text(&line, at, px(h));
            };
            for c in &cols {
                label(column_name(c.col), left + c.x, 0., c.width, top);
            }
            for r in &rows {
                label(r.row.to_string(), 0., top + r.y, left, r.height);
            }
        }
        // グラフ。繰り返す行と列には出さない。
        let sizes = book.sizes(*sheet);
        let hidden = book.hidden_rows(*sheet);
        let first_row = rows.iter().find(|item| item.row >= page.rows.0);
        let first_col = cols.iter().find(|item| item.col >= page.columns.0);
        let (Some(row), Some(col)) = (first_row, first_col) else { return };
        let inside = Bounds::from_corners(
            point(px(left + col.x), px(top + row.y)),
            point(px(left + width), px(top + height)),
        );
        let place_of = |place: &Placement| {
            let away = |from: u32, to: u32, size: &dyn Fn(u32) -> f32| -> f32 {
                if from <= to {
                    (from..to).map(size).sum()
                } else {
                    -(to..from).map(size).sum::<f32>()
                }
            };
            let height = |row: u32| if hidden.contains(&row) { 0. } else { sizes.row_height(row) };
            let x = away(col.col, place.anchor.column, &|c| sizes.col_width(c)) + place.offset_x;
            let y = away(row.row, place.anchor.row, &height) + place.offset_y;
            let bounds = Bounds::new(
                inside.origin + point(px(x), px(y)),
                size(px(place.width), px(place.height)),
            );
            // 高さのない線も、紙の中にあれば描く。
            let near = bounds.dilate(px(1.));
            (!near.intersect(&inside).is_empty()).then_some(bounds)
        };
        for chart in book.charts().iter().map(|entry| &entry.chart).filter(|c| c.sheet == *sheet) {
            let Some(bounds) = place_of(&chart.placement) else { continue };
            let data = chart.resolve(book);
            pen.clip(inside, |pen| {
                pen.fill(bounds, theme.card);
                charts::paint_chart(&data, &theme, bounds, pen);
                let (right, bottom) = (bounds.right(), bounds.bottom());
                let corner = bounds.origin;
                let ends = [
                    corner,
                    point(right, corner.y),
                    point(right, bottom),
                    point(corner.x, bottom),
                    corner,
                ];
                pen.lines(vec![ends.to_vec()], 1., gray);
            });
        }
        for figure in book.figures(*sheet) {
            let Some(bounds) = place_of(&figure.placement) else { continue };
            let shown = match &figure.body {
                Body::Picture(picture) => Some(imaging::wait(picture, pen.app())),
                Body::Shape(_) => None,
            };
            pen.clip(inside, |pen| figures::paint(figure, (false, false), shown, bounds, pen));
        }
    }

    /// 余白に出す文字。
    fn edges(&self, book: &Book, papers: &[Paper], index: usize, pen: &mut Pen) {
        let paper = &papers[index];
        let setup = &paper.setup;
        let (width, height) = setup.page_size();
        let inch = |inch: f64| inch as f32 * INCH;
        let look = Look::new(font("Yu Gothic UI"), 13., gpui::rgb(0x202020));
        let line_height = 18.;
        let tops = [
            (&setup.header, inch(setup.margins.header)),
            (&setup.footer, height - inch(setup.margins.footer) - line_height),
        ];
        let sheet = book.sheet_names().nth(paper.sheet).unwrap_or_default();
        for (text, top) in tops {
            for (slot, pieces) in sections(text).iter().enumerate() {
                let text: String = pieces
                    .iter()
                    .map(|piece| match piece {
                        Piece::Text(text) => text.clone(),
                        Piece::Page => (index + 1).to_string(),
                        Piece::Pages => papers.len().to_string(),
                        Piece::Sheet => sheet.to_owned(),
                        Piece::File => self.facts.file.clone(),
                        Piece::Date => self.facts.date.clone(),
                        Piece::Time => self.facts.time.clone(),
                    })
                    .collect();
                if text.trim().is_empty() {
                    continue;
                }
                let line = pen.line(&text, &look);
                let (left, right) = (inch(setup.margins.left), inch(setup.margins.right));
                let x = match slot {
                    0 => left,
                    1 => (left + width - right - line.width()) / 2.,
                    _ => width - right - line.width(),
                };
                pen.text(&line, point(px(x), px(top)), px(line_height));
            }
        }
    }
}

fn headings(setup: &PrintSetup) -> (f32, f32) {
    if setup.headings { (ROW_HEADER_WIDTH, COL_HEADER_HEIGHT) } else { (0., 0.) }
}

/// 紙に並ぶ行と列。繰り返すものを先に置く。
fn items(book: &Book, paper: &Paper) -> (Vec<RowLayoutItem>, Vec<ColLayoutItem>) {
    let sizes = book.sizes(paper.sheet);
    let hidden = book.hidden_rows(paper.sheet);
    let page = &paper.page;
    let numbers = |titles: Option<(u32, u32)>, own: (u32, u32)| {
        titles.into_iter().flat_map(|(first, last)| first..=last).chain(own.0..=own.1)
    };
    let mut at = 0.;
    let rows = numbers(page.title_rows, page.rows)
        .filter(|row| !hidden.contains(row) && sizes.row_height(*row) > 0.)
        .map(|row| {
            let (y, height) = (at, sizes.row_height(row));
            at += height;
            RowLayoutItem { row, y, height }
        })
        .collect();
    let mut at = 0.;
    let cols = numbers(page.title_columns, page.columns)
        .filter(|col| sizes.col_width(*col) > 0.)
        .map(|col| {
            let (x, width) = (at, sizes.col_width(col));
            at += width;
            ColLayoutItem { col, x, width }
        })
        .collect();
    (rows, cols)
}

fn extent_of(rows: &[RowLayoutItem], cols: &[ColLayoutItem]) -> (f32, f32) {
    (cols.last().map_or(0., |c| c.x + c.width), rows.last().map_or(0., |r| r.y + r.height))
}

/// 結合したセルの置き場所。前のページから続くものは、始まりを紙の外に置く。
fn area_place(
    book: &Book,
    sheet: usize,
    area: Area,
    rows: &[RowLayoutItem],
    cols: &[ColLayoutItem],
    (left, top): (f32, f32),
) -> Option<Bounds<Pixels>> {
    let sizes = book.sizes(sheet);
    let hidden = book.hidden_rows(sheet);
    let row = rows.iter().find(|item| (area.first.row..=area.last.row).contains(&item.row))?;
    let columns = area.first.column..=area.last.column;
    let col = cols.iter().find(|item| columns.contains(&item.col))?;
    let height = |row: u32| if hidden.contains(&row) { 0. } else { sizes.row_height(row) };
    let y = row.y - (area.first.row..row.row).map(height).sum::<f32>();
    let x = col.x - (area.first.column..col.col).map(|c| sizes.col_width(c)).sum::<f32>();
    let whole = (area.first.row..=area.last.row).map(height).sum::<f32>();
    let wide = columns.map(|column| sizes.col_width(column)).sum::<f32>();
    Some(Bounds::new(point(px(left + x), px(top + y)), size(px(wide), px(whole))))
}

/// 紙の上の、表の場所。
fn body_place(book: &Book, paper: &Paper) -> Bounds<Pixels> {
    let (rows, cols) = items(book, paper);
    let (width, height) = extent_of(&rows, &cols);
    let (left, top) = headings(&paper.setup);
    // 端の罫線が欠けないように、少しだけ広げる。
    let edge = 2.;
    let width = (left + width + edge) * paper.scale;
    let height = (top + height + edge) * paper.scale;
    let (mut x, mut y, room, tall) = paper.setup.body();
    let (width, height) = (width.min(room + edge), height.min(tall + edge));
    if paper.setup.center_across {
        x += ((room - width) / 2.).max(0.);
    }
    if paper.setup.center_down {
        y += ((tall - height) / 2.).max(0.);
    }
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_crisp_sheet_core::style::{Color, StylePatch};

    fn pages(book: &Book, what: What) -> Vec<Page> {
        let setup = Arc::new(book.print(0).clone());
        let selection = Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, 2) };
        plan(book, what, 0, selection, &setup).into_iter().map(|paper| paper.page).collect()
    }

    #[test]
    fn whole_columns_stop_at_the_content() {
        let mut book = Book::new();
        assert!(pages(&book, What::Sheet).is_empty());
        crate::grid::m5::enter_text(&mut book, 0, Pos::new(3, 2), "5", true).unwrap();
        let mut setup = book.print(0).clone();
        setup.areas = vec![Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, 4) }];
        book.set_print(0, setup).unwrap();
        for what in [What::Sheet, What::Selection] {
            let found = pages(&book, what);
            assert_eq!((found.len(), found[0].rows), (1, (1, 3)), "{what:?}");
        }
    }

    #[test]
    fn painted_cells_are_printed_without_values() {
        let mut book = Book::new();
        let area = Area { first: Pos::new(2, 2), last: Pos::new(9, 3) };
        let patch = StylePatch { fill: Some(Some(Color::BLACK)), ..Default::default() };
        book.apply_style(0, area, &patch).unwrap();
        let found = pages(&book, What::Sheet);
        assert_eq!((found[0].rows, found[0].columns), ((1, 9), (1, 3)));
    }
}
