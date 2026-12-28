//! 設定画面と、未保存の変更を閉じるときの確認画面。

use gpui::{AnyElement, ClickEvent, Context, div, prelude::*, px};

use crate::backups;
use crate::files::SaveQuestion;
use crate::grid::state::CloseTarget;
use crate::settings::ThemeMode;
use crate::views::{PendingSave, Root, centered, line, sheet};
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

    /// 前の起動が残した控えを、復元するか破棄するか。
    pub(crate) fn restore_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.found_backups.clear();
            cx.notify();
        });
        let rows = self.found_backups.iter().map(|found| {
            let name = found.path.as_deref().and_then(|path| path.file_name());
            let name = name.map_or_else(
                || "名前のないブック".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            );
            div()
                .min_h(px(34.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(div().flex_none().text_color(theme.sub).child(backups::ago(found.written)))
        });
        centered(
            "restore",
            sheet("restore-card", "保存していないブックがあります", &theme, close)
                .gap(px(16.))
                .child(div().flex().flex_col().children(rows))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("restore-discard", "破棄", false, &theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                for found in std::mem::take(&mut this.found_backups) {
                                    let _ = found.discard();
                                }
                                cx.notify();
                            }),
                        ))
                        .child(button("restore-open", "復元", true, &theme).on_click(
                            cx.listener(|this, _, window, cx| this.restore_backups(window, cx)),
                        )),
                ),
        )
    }

    /// 保存する前の確認。失われるものを挙げ、別の名前で保存する道を残す（F9・P3）。
    pub(crate) fn save_dialog(&self, save: PendingSave, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_save(cx));
        let (title, lines, accept) = match &save.question {
            SaveQuestion::Losses(losses) => (
                "一部の内容は保存されません",
                std::iter::once("保存したファイルには、次の内容が残りません。".to_owned())
                    .chain(losses.iter().map(|lost| format!("・{lost}")))
                    .collect::<Vec<_>>(),
                "このまま保存",
            ),
            SaveQuestion::ChangedOutside => (
                "ファイルが変更されています",
                vec![
                    "開いた後に、ほかのアプリがこのファイルを変更しました。".to_owned(),
                    "上書きすると、その変更は失われます。".to_owned(),
                ],
                "上書き",
            ),
        };
        let doc_id = save.doc_id;
        centered(
            "confirm-save",
            sheet("confirm-save-card", title, &theme, close)
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_color(theme.sub)
                        .children(lines.into_iter().map(|line| div().child(line))),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("save-cancel", "キャンセル", false, &theme)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_save(cx))),
                        )
                        .child(button("save-accept", accept, false, &theme).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.accept_save(save.clone(), window, cx);
                            },
                        )))
                        .child(button("save-other", "別の名前で保存", true, &theme).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.confirm_save = None;
                                this.start_save_doc(doc_id, true, window, cx);
                                cx.notify();
                            }),
                        )),
                ),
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
