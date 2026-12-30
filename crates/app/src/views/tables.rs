//! テーブルの画面。作る、名前・見出し・縞・集計行・見た目を変える、ただの表に戻す。

use gpui::{
    AnyElement, ClickEvent, Context, Focusable, IntoElement, Role, Window, div, prelude::*, px,
};
use rust_crisp_sheet_core::address::{Pos, column_name};
use rust_crisp_sheet_core::style::Color;
use rust_crisp_sheet_core::table::{Table, Total, look};
use rust_crisp_sheet_core::{Area, EditError};

use crate::grid::m4::{detect_table_area, infer_has_header};
use crate::grid::sections::Group;
use crate::theme::Theme;
use crate::views::Root;
use crate::views::history::quiet;
use crate::views::panels::chip;
use crate::views::rail::wide_button;
use crate::widgets::{choices, glyph, icon_button, input_box, tip};

/// 選べる見た目。濃さの種類ごとに、7つの色を並べる。
const STYLES: [(&str, u32, &str); 3] =
    [("Light", 1, "淡い縞"), ("Medium", 1, "色の見出し"), ("Medium", 8, "色の全体")];
const COLORS: [&str; 7] = ["黒", "青", "オレンジ", "灰", "黄", "水色", "緑"];

/// 名前を打っているテーブル。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TableNaming {
    doc: u64,
    sheet: usize,
    id: u32,
}

impl Root {
    /// 選んでいるセルのあるテーブル。
    fn current_table(&self) -> Option<Table> {
        let doc = self.workspace.doc();
        let at = self.workspace.active_cell();
        doc.read_book(|book| book.table_at(doc.active_sheet, at).cloned()).flatten()
    }

    fn change_table(
        &mut self,
        change: impl FnOnce(&mut rust_crisp_sheet_core::Book, usize) -> Result<(), EditError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let sheet = self.workspace.doc().active_sheet;
        let done = self.workspace.change_book(|book| change(book, sheet));
        cx.notify();
        match done {
            Ok(()) => true,
            Err(error) => {
                self.workspace.set_error(error);
                false
            }
        }
    }

    /// 選んだ範囲をテーブルにする。もうテーブルの中なら、設定を見せる。
    pub(crate) fn make_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_edit(window, cx) {
            return;
        }
        if self.current_table().is_none() {
            let selection = self.workspace.selection_area();
            let mut header = true;
            let made = self.change_table(
                |book, sheet| {
                    let area = detect_table_area(book, sheet, selection);
                    header = area.first.row == area.last.row || infer_has_header(book, sheet, area);
                    // 文字だけの表では、見出しがあるとみなす。
                    let first = area.first.row;
                    header |= (area.first.column..=area.last.column).all(|column| {
                        let value = book.value(sheet, Pos::new(first, column));
                        matches!(value, rust_crisp_sheet_core::Value::Text(_))
                    });
                    book.add_table(sheet, area, header).map(drop)
                },
                cx,
            );
            if !made {
                return;
            }
            if !header {
                self.workspace.set_info(
                    "見出しのないテーブルにしました。「見出し」を押すと、すぐ上の行を見出しにします",
                );
            }
            self.sync_inputs(window, cx);
        }
        self.show_group(Group::Table, window, cx);
    }

    pub(crate) fn commit_table_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(naming) = self.table_naming else { return };
        let name = self.table_input.read(cx).text().trim().to_owned();
        if self.change_table(|book, sheet| book.rename_table(sheet, naming.id, &name), cx) {
            self.table_naming = None;
            window.focus(&self.grid_focus, cx);
        }
    }

    pub(crate) fn table_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let Some(table) = self.current_table() else {
            return div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    wide_button("table-make", "選んだ範囲をテーブルにする", &theme)
                        .on_click(cx.listener(|this, _, window, cx| this.make_table(window, cx))),
                )
                .child(quiet("テーブルのセルを選ぶと、ここで設定を変えられます", theme.sub))
                .into_any_element();
        };
        let id = table.id;
        let selection = self.workspace.selection_area();
        let can_resize = selection.first != selection.last && selection != table.area;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(self.table_title(&table, cx))
            .child(self.table_parts(&table, cx))
            .when(table.totals, |d| d.child(self.total_choices(&table, cx)))
            .child(self.table_styles(&table, cx))
            .when(can_resize, |d| {
                d.child(wide_button("table-resize", "選んだ範囲に広げる・縮める", &theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.change_table(|b, sheet| b.resize_table(sheet, id, selection), cx);
                    }),
                ))
            })
            .child(wide_button("table-remove", "ただの表に戻す", &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.change_table(|book, sheet| book.remove_table(sheet, id), cx);
                },
            )))
            .into_any_element()
    }

    fn table_title(&self, table: &Table, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let doc = self.workspace.doc();
        let naming = TableNaming { doc: doc.id, sheet: doc.active_sheet, id: table.id };
        if self.table_naming == Some(naming) {
            return div().flex().child(input_box(&self.table_input, &theme, cx)).into_any_element();
        }
        let name = table.name.clone();
        div()
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().text_size(px(12.5)).child(table.name.clone()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.sub)
                            .child(table.area.to_string()),
                    ),
            )
            .child(
                icon_button("table-name", glyph::EDIT, "テーブルの名前を変える", false, &theme)
                    .size(px(26.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.table_input.update(cx, |input, cx| {
                            input.set_text_silent(&name, false, window, cx);
                            input.select_whole(window, cx);
                        });
                        this.table_naming = Some(naming);
                        window.focus(&this.table_input.focus_handle(cx), cx);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn table_parts(&self, table: &Table, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let id = table.id;
        let (header, totals) = (table.header, table.totals);
        let look = |key: &'static str, label: &'static str, on: bool, set: fn(&mut Table)| {
            chip(key, label, on, &theme).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.change_table(|book, sheet| book.style_table(sheet, id, set), cx);
                },
            ))
        };
        let looks = [
            look("table-rows", "行の縞", table.row_stripes, |t| t.row_stripes ^= true),
            look("table-columns", "列の縞", table.column_stripes, |t| t.column_stripes ^= true),
            look("table-first", "最初の列", table.first_column, |t| t.first_column ^= true),
            look("table-last", "最後の列", table.last_column, |t| t.last_column ^= true),
        ];
        choices(2)
            .child(chip("table-header", "見出し", header, &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.change_table(|book, sheet| book.set_table_header(sheet, id, !header), cx);
                },
            )))
            .child(chip("table-totals", "集計行", totals, &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.change_table(|book, sheet| book.set_table_totals(sheet, id, !totals), cx);
                },
            )))
            .children(looks)
    }

    /// 選んでいる列の、集計の計算。
    fn total_choices(&self, table: &Table, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let id = table.id;
        let column = self.workspace.active_cell().column;
        let doc = self.workspace.doc();
        let sheet = doc.active_sheet;
        let now = doc.read_book(|book| book.table_total(sheet, table, column)).flatten();
        let every = Total::ALL.map(Some).into_iter().chain([None]);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(quiet(format!("{} 列の集計", column_name(column)), theme.sub))
            .child(choices(3).children(every.enumerate().map(|(index, total)| {
                let label = total.map_or("なし", Total::name);
                chip(("table-total", index), label, total.is_some() && total == now, &theme)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change_table(
                            |b, sheet| b.set_table_total(sheet, id, column, total),
                            cx,
                        );
                    }))
            })))
    }

    fn table_styles(&self, table: &Table, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let id = table.id;
        let mut all = div().flex().flex_col().gap(px(5.));
        for (row, (kind, first, label)) in STYLES.into_iter().enumerate() {
            all = all.child(div().w_full().grid().grid_cols(7).gap(px(4.)).children(
                COLORS.into_iter().enumerate().map(|(index, color)| {
                    let name = format!("TableStyle{kind}{}", first + index as u32);
                    let on = table.style.as_deref() == Some(name.as_str());
                    sample(row * 7 + index, &name, format!("{label}（{color}）"), on, &theme)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let style = Some(name.clone());
                            this.change_table(
                                |book, sheet| book.style_table(sheet, id, |t| t.style = style),
                                cx,
                            );
                        }))
                }),
            ));
        }
        all.child(chip("table-plain", "色を付けない", table.style.is_none(), &theme).on_click(
            cx.listener(move |this, _, _, cx| {
                this.change_table(|b, sheet| b.style_table(sheet, id, |t| t.style = None), cx);
            }),
        ))
    }
}

/// 見た目の見本。見出しと2つの行だけの、小さな表。
fn sample(
    index: usize,
    style: &str,
    label: String,
    on: bool,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    let area = Area { first: Pos::new(1, 1), last: Pos::new(4, 1) };
    let mut table = Table::new(0, String::new(), area);
    table.style = Some(style.to_owned());
    let paint = |color: Color| gpui::Rgba {
        r: f32::from(color.r) / 255.,
        g: f32::from(color.g) / 255.,
        b: f32::from(color.b) / 255.,
        a: 1.,
    };
    let rows = (1..=4).map(|row| {
        let look = look(&table, Pos::new(row, 1));
        div()
            .flex_1()
            .w_full()
            .bg(look.fill.map_or(paint(Color::WHITE), paint))
            .when_some(look.bottom.filter(|_| row == 1), |d, color| {
                d.border_b_1().border_color(paint(color))
            })
    });
    div()
        .id(("table-style", index))
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
        .tooltip(tip(label, *theme))
        .h(px(24.))
        .p(px(2.))
        .rounded(px(6.))
        .border_2()
        .border_color(if on { theme.accent } else { theme.line })
        .cursor_pointer()
        .child(div().size_full().rounded(px(2.)).overflow_hidden().flex().flex_col().children(rows))
}
