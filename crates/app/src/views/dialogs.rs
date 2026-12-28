//! 設定画面と、未保存の変更を閉じるときの確認画面。

use gpui::{AnyElement, ClickEvent, Context, div, prelude::*, px};

use crate::grid::state::CloseTarget;
use crate::settings::ThemeMode;
use crate::views::{Root, centered, line, sheet};
use crate::widgets::{button, segment, segments, slider};

impl Root {
    pub(crate) fn options(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.options_open = false;
            cx.notify();
        });
        let mode_index = match self.settings.theme {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        };
        let modes = [
            ("自動", ThemeMode::System),
            ("ライト", ThemeMode::Light),
            ("ダーク", ThemeMode::Dark),
        ];
        let theme_row = line("外観").child(segments(
            "theme-mode",
            &theme,
            Some(mode_index),
            modes.into_iter().enumerate().map(|(i, (label, mode))| {
                segment(("mode", i), label, mode == self.settings.theme, &theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.settings.theme = mode;
                        let _ = this.settings.save();
                        cx.notify();
                    }),
                )
            }),
        ));
        let weak_change = cx.entity().downgrade();
        let weak_finish = cx.entity().downgrade();
        let glass_row = line("ガラス").child(slider(
            "ガラスの透け方",
            self.settings.glass,
            self.slider_held,
            &theme,
            move |value, _, cx| {
                let _ = weak_change.update(cx, |this, cx| {
                    this.slider_held = true;
                    this.settings.glass = value;
                    cx.notify();
                });
            },
            move |_, cx| {
                let _ = weak_finish.update(cx, |this, cx| {
                    this.slider_held = false;
                    let _ = this.settings.save();
                    cx.notify();
                });
            },
        ));
        centered(
            "options",
            sheet("options-card", "設定", &theme, close)
                .gap(px(8.))
                .child(theme_row)
                .child(glass_row),
        )
    }

    pub(crate) fn close_dialog(&self, target: CloseTarget, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.confirm_close = None;
            cx.notify();
        });
        let body = match target {
            CloseTarget::Book(doc_id) => {
                let name = self
                    .workspace
                    .doc_index_by_id(doc_id)
                    .map_or("このブック", |i| self.workspace.docs[i].title.as_str());
                format!("「{name}」には保存していない変更があります。")
            }
            CloseTarget::Window => {
                let dirty_count = self
                    .workspace
                    .docs
                    .iter()
                    .filter(|d| self.workspace.is_doc_dirty_by_id(d.id))
                    .count();
                if dirty_count > 1 {
                    format!("保存していない変更のあるブックが {dirty_count} 冊あります。")
                } else {
                    "保存していない変更のあるブックがあります。".to_owned()
                }
            }
        };
        centered(
            "confirm-close",
            sheet("confirm-close-card", "変更を保存しますか", &theme, close)
                .gap(px(16.))
                .child(div().text_color(theme.sub).child(body))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("close-cancel", "キャンセル", false, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.confirm_close = None;
                                cx.notify();
                            }),
                        ))
                        .child(button("close-discard", "保存しない", false, &theme).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.complete_close(target, window, cx);
                                cx.notify();
                            }),
                        ))
                        .child(button("close-save", "保存", true, &theme).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.begin_save_and_close(target, window, cx);
                            },
                        ))),
                ),
        )
    }
}
