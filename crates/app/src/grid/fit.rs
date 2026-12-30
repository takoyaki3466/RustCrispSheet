//! 折り返しのあるセルに、行の高さを合わせる。手で決めた高さと、結合したセルは変えない。

use gpui::Window;
use rust_crisp_sheet_core::address::MAX_COLUMNS;
use rust_crisp_sheet_core::{Area, Book, Pos};

use crate::grid::document::{CachedCell, Document};
use crate::grid::style_ui::font_size_px;
use crate::grid::wrap::{cell_font, line_height, text_width, wrap_with_font};

/// 直前の変更で高さの合わなくなった行を、合わせ直す。高さは、その変更と一緒に元に戻る。
pub fn fit_rows(doc: &mut Document, window: &Window) {
    // 裏でブックを使っている間は `None` になり、次に描くときに合わせる。
    if doc.read_book(Book::needs_fit) == Some(true) {
        doc.write_book(|book| {
            let heights = measure(book, window);
            book.fit_rows(&heights);
        });
    }
}

fn measure(book: &Book, window: &Window) -> Vec<(usize, u32, f32)> {
    let mut heights = Vec::new();
    for (sheet, rows) in book.rows_to_fit() {
        let (sizes, styles, merges) = (book.sizes(sheet), book.style(sheet), book.merges(sheet));
        for run in rows.chunk_by(|a, b| a + 1 == *b) {
            let (Some(first), Some(last)) = (run.first(), run.last()) else { continue };
            // 中身のなくなった行は、標準の高さに戻す。
            let mut needed = vec![0_f32; run.len()];
            // 結合したセルの高さは測れないので、結合の掛かる行は、今の高さより縮めない。
            let band = Area { first: Pos::new(*first, 1), last: Pos::new(*last, MAX_COLUMNS) };
            for merge in merges.intersecting(band) {
                for row in merge.first.row.max(*first)..=merge.last.row.min(*last) {
                    needed[(row - first) as usize] = sizes.row_height(row);
                }
            }
            book.visit_rows_in(sheet, *first..last + 1, |row, cells| {
                for used in cells {
                    let at = Pos::new(row, used.column);
                    let slot = &mut needed[(row - first) as usize];
                    if merges.find(at).is_some() {
                        continue;
                    }
                    let format = used.cell.format.as_deref();
                    let value = book.value(sheet, at);
                    let Some(shown) = CachedCell::from_value(&value, format) else { continue };
                    let style = styles.get(at);
                    let size = font_size_px(style.font_size);
                    let lines = if style.wrap {
                        let width = text_width(sizes.kept_width(at.column), &style);
                        wrap_with_font(&shown.text, width, &cell_font(&style), size, window).len()
                    } else {
                        1
                    };
                    let height = lines as f32 * line_height(size) + 4.;
                    *slot = slot.max(height.ceil());
                }
                true
            });
            heights.extend(run.iter().zip(needed).map(|(row, height)| (sheet, *row, height)));
        }
    }
    heights
}
