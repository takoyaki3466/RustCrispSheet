//! 下端の帯（進み具合・中止・エラー説明・フィルター状態・選択範囲の集計）。

use gpui::{AnyElement, Context, Div, div, prelude::*, px};
use rust_crisp_sheet_core::{Value, format};

use crate::grid::state::SummaryState;
use crate::views::Root;
use crate::views::rules::separator_name;
use crate::widgets::{glyph, icon, link, progress_bar, tip};

impl Root {
    pub(crate) fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let filter_status = self.workspace.filter_status();

        let left: AnyElement = if let Some(job) = &self.file_job {
            let pct = (job.progress() * 100.).round() as u32;
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(div().text_size(px(12.)).text_color(theme.sub).child(job.label()))
                .child(progress_bar(job.progress(), &theme))
                .child(div().text_size(px(12.)).text_color(theme.sub).child(format!("{pct}%")))
                .child(link("cancel-job", "中止", &theme).text_size(px(12.)).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(job) = &this.file_job {
                            job.cancel();
                        }
                        cx.notify();
                    },
                )))
                .into_any_element()
        } else if let Some(ctrl) = &self.paste_control {
            let pct = (ctrl.progress() * 100.).round() as u32;
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.sub)
                        .child("貼り付けを準備しています"),
                )
                .child(progress_bar(ctrl.progress(), &theme))
                .child(div().text_size(px(12.)).text_color(theme.sub).child(format!("{pct}%")))
                .child(link("cancel-paste", "中止", &theme).text_size(px(12.)).on_click(
                    cx.listener(|this, _, _, cx| {
                        if let Some(ctrl) = &this.paste_control {
                            ctrl.cancel();
                        }
                        cx.notify();
                    }),
                ))
                .into_any_element()
        } else if let Some(notice) = &self.workspace.notice {
            let color = if notice.is_error { theme.danger } else { theme.sub };
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .when(notice.is_error, |d| {
                    d.child(icon(glyph::WARNING, 12.).text_color(theme.danger))
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(color)
                        .child(notice.message.clone()),
                )
                .child(link("dismiss-notice", "閉じる", &theme).text_size(px(12.)).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.workspace.clear_notice();
                        cx.notify();
                    }),
                ))
                .into_any_element()
        } else if let Some(waiting) = self.waiting_status(cx) {
            waiting
        } else if let Some(exp) = self.workspace.active_error() {
            let detail = match exp.causes.first() {
                Some(cause) => format!("{}  {}  {}", exp.title, cause, exp.fix),
                None => format!("{}  {}", exp.title, exp.fix),
            };
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .child(exp.kind.to_string()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme.text)
                        .child(detail),
                )
                .when_some(exp.source, |d, (sheet, pos)| {
                    d.child(
                        link("jump-err-src", format!("もとを見る（{pos}）"), &theme)
                            .text_size(px(12.))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Err(err) = this.workspace.jump_to(sheet, pos) {
                                    this.workspace.set_error(err.to_string());
                                } else {
                                    this.grid.ensure_active_visible(&mut this.workspace);
                                    this.sync_inputs(window, cx);
                                }
                                cx.notify();
                            })),
                    )
                })
                .into_any_element()
        } else {
            div().into_any_element()
        };

        // フィルターで隠れた行があることが分かる表示と、解除の方法をいつも出す。
        let filter_indicator = filter_status.has_filter.then(|| {
            let label = if self.workspace.hidden_cache.computing {
                "フィルター計算中…".to_owned()
            } else if filter_status.hidden_count > 0 {
                let shown =
                    filter_status.total_data_rows.saturating_sub(filter_status.hidden_count);
                format!(
                    "フィルター中  {}行中 {}行を表示（{}行を非表示）",
                    filter_status.total_data_rows, shown, filter_status.hidden_count
                )
            } else if filter_status.has_conditions {
                "フィルター適用中（非表示なし）".to_owned()
            } else {
                "フィルター有効".to_owned()
            };
            let color = if filter_status.hidden_count > 0 { theme.accent_text } else { theme.sub };
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(div().text_size(px(12.)).text_color(color).child(label))
                .child(
                    link("status-clear-filter", "フィルターを解除", &theme)
                        .text_size(px(12.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Err(err) = this.workspace.clear_filter() {
                                this.workspace.set_error(err.to_string());
                            }
                            cx.notify();
                        })),
                )
        });

        // 描画のたびに集計せず、キャッシュ済みの結果だけを表示する。計算中は前の値を出さない。
        let mut stats = Vec::new();
        match &self.workspace.summary_state {
            SummaryState::Empty => {}
            SummaryState::Computing => stats.push("集計中…".to_owned()),
            SummaryState::Ready(summary) => {
                if let Some(sum) = summary.sum {
                    stats.push(format!("合計 {}", summary_number(sum, "#,##0.####")));
                }
                if let Some(avg) = summary.average {
                    stats.push(format!("平均 {}", summary_number(avg, "#,##0.##")));
                }
                stats.push(format!("個数 {}", summary.count));
            }
        }

        let csv = self.workspace.doc().csv_style().map(|style| {
            let name = format!("{}、{}", style.charset.name(), separator_name(style.separator));
            link("csv-style", name, &theme)
                .flex_none()
                .text_size(px(12.))
                .tooltip(tip("文字コードと区切りを選び直す", theme))
                .on_click(cx.listener(|this, _, _, cx| this.open_csv_panel(cx)))
        });

        div()
            .h(px(30.))
            .px(px(10.))
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(div().flex_1().min_w_0().child(left))
            .children(filter_indicator)
            .children(self.sharing_status(cx))
            .children(csv)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(16.))
                    .text_size(px(12.))
                    .text_color(theme.sub)
                    .children(stats.into_iter().map(|s| div().child(s))),
            )
    }
}

/// 集計の数。割り切れるときに、小数点だけが残らないようにする。
fn summary_number(number: f64, format: &str) -> String {
    let text = format::display(&Value::Number(number), Some(format));
    text.strip_suffix('.').map(str::to_owned).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_numbers_have_no_trailing_point() {
        assert_eq!(summary_number(1480., "#,##0.####"), "1,480");
        assert_eq!(summary_number(2.5, "#,##0.####"), "2.5");
    }
}
