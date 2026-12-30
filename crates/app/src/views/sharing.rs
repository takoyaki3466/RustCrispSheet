//! 同じファイルをほかの人と使うときの画面（N7）。開いている人、保存時の統合、書けないときの待ち。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use gpui::{AnyElement, ClickEvent, Context, FontWeight, Window, div, prelude::*, px};
use rust_crisp_sheet_core::Pos;
use rust_crisp_sheet_io::diff::Difference;
use rust_crisp_sheet_io::merge::{Conflict, Pick};
use rust_crisp_sheet_io::presence::{self, Person, Presence};

use crate::files::{SaveConsent, SaveQuestion};
use crate::grid::sections::Section;
use crate::history::Taken;
use crate::views::history::{quiet, shown};
use crate::views::panels::chip;
use crate::views::rail::stack;
use crate::views::{PendingSave, Root, centered, sheet};
use crate::widgets::{button, choices, link, tip};

/// 書けるようになったかを確かめる間隔。
const RETRY: Duration = Duration::from_secs(2);
/// 選ぶ画面に、一度に出す数。残りは「すべて」で選ぶ。
const ROWS: usize = 100;

/// ほかのアプリが開いていて、保存できなかったブック。
#[derive(Clone, Debug)]
pub(crate) struct Waiting {
    pub doc_id: u64,
    pub path: PathBuf,
    /// もう書ける。
    pub free: bool,
}

#[derive(Default)]
pub(crate) struct Sharing {
    /// 自分が開いている印。ブックの番号ごとに持つ。
    marks: BTreeMap<u64, Presence>,
    people: BTreeMap<u64, Vec<Person>>,
    /// 開いた後に、ほかで変わったブック。
    changed: BTreeSet<u64>,
    looking: bool,
    pub waiting: Option<Waiting>,
    /// 食い違った所の、選んだほう。
    picks: Vec<Option<Pick>>,
}

impl Sharing {
    /// 確かめる画面を新しく出すとき。
    pub fn start_picking(&mut self, question: &SaveQuestion) {
        let count = if let SaveQuestion::Conflicts(all) = question { all.len() } else { 0 };
        self.picks = vec![None; count];
    }

    pub fn saved(&mut self, doc_id: u64) {
        self.changed.remove(&doc_id);
        if self.waiting.as_ref().is_some_and(|waiting| waiting.doc_id == doc_id) {
            self.waiting = None;
        }
    }

    #[cfg(test)]
    pub fn names(&self, doc_id: u64) -> Vec<String> {
        self.people.get(&doc_id).into_iter().flatten().map(|p| p.name.clone()).collect()
    }

    #[cfg(test)]
    pub fn pick_all(&mut self, pick: Pick) {
        self.picks.fill(Some(pick));
    }
}

impl Root {
    // ---- 開いている人 ----

    /// 開いている印を置き、ほかの人の印を読むことを、一定の間隔で続ける。
    pub(crate) fn start_sharing(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(presence::INTERVAL).await;
                if this.update(cx, |root, cx| root.look_around(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn look_around(&mut self, cx: &mut Context<Self>) {
        if self.sharing.looking {
            return;
        }
        self.sharing.looking = true;
        let keeping = self.keeping();
        let docs: Vec<_> = self
            .workspace
            .docs
            .iter()
            .filter_map(|doc| Some((doc.id, doc.path.clone()?, doc.shared_file())))
            .collect();
        let mut marks = std::mem::take(&mut self.sharing.marks);
        let task = cx.background_executor().spawn(async move {
            let (mut kept, mut people, mut changed) =
                (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
            for (id, path, shared) in docs {
                let side = keeping.side(&path);
                if let Some(side) = &side {
                    let old = marks.remove(&id).filter(|mark| mark.is_for(side, &keeping.user));
                    let mark = match old {
                        Some(mut mark) => mark.refresh().map(|()| mark),
                        None => Presence::join(side, &keeping.user, &keeping.writer),
                    };
                    // 印を置けなくても、ほかの人は見られる。
                    kept.extend(mark.ok().map(|mark| (id, mark)));
                }
                people.insert(id, presence::others(&path, side.as_ref(), kept.get(&id)));
                // 保存などで使っている間は、次の回に見る。
                if let Ok(file) = shared.try_lock()
                    && file.changed_outside().unwrap_or(false)
                {
                    changed.insert(id);
                }
            }
            (kept, people, changed)
        });
        cx.spawn(async move |this, cx| {
            let (marks, people, changed) = task.await;
            let _ = this.update(cx, |root, cx| {
                let sharing = &mut root.sharing;
                sharing.looking = false;
                sharing.marks = marks;
                if (&sharing.people, &sharing.changed) != (&people, &changed) {
                    (sharing.people, sharing.changed) = (people, changed);
                    root.history.stale = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn people(&self) -> &[Person] {
        self.sharing.people.get(&self.workspace.doc().id).map_or(&[], Vec::as_slice)
    }

    /// 下端の帯に出す、開いている人。押すと「履歴」を開く。
    pub(crate) fn sharing_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let people = self.people();
        let changed = self.sharing.changed.contains(&self.workspace.doc().id);
        let text = match people {
            [] if changed => "ほかで変更されています".to_owned(),
            [] => return None,
            [one] => format!("{}さんも開いています", one.name),
            [one, rest @ ..] => format!("{}さんと、ほか{}人が開いています", one.name, rest.len()),
        };
        Some(
            link("sharing", text, &theme)
                .text_size(px(12.))
                .tooltip(tip("共有の状態を見る", theme))
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.settings.section != Some(Section::History) {
                        this.open_section(Section::History, window, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    /// 「履歴」の操作盤の「共有」。
    pub(crate) fn sharing_group(&self) -> AnyElement {
        let theme = self.theme;
        let id = self.workspace.doc().id;
        let people = self.people();
        let row = |text: String| div().text_size(px(13.)).truncate().child(text);
        stack("sharing-group")
            .gap(px(4.))
            .children(people.iter().map(|person| {
                let how = if person.excel { "（Excel）" } else { "" };
                row(format!("{}{how}", person.name))
            }))
            .when(people.is_empty(), |d| {
                d.child(quiet("ほかに開いている人は見つかりません", theme.sub))
            })
            .when(self.sharing.changed.contains(&id), |d| {
                d.child(quiet(
                    "開いた後に、ほかで変更されました。保存すると、両方の変更を合わせます。",
                    theme.sub,
                ))
            })
            .when(!self.sharing.marks.contains_key(&id), |d| {
                d.child(quiet(
                    "履歴を残さないフォルダでは、自分が開いていることは相手に伝わりません。",
                    theme.sub,
                ))
            })
            .into_any_element()
    }

    // ---- 書けないときの待ち ----

    /// ほかのアプリが閉じるのを待つ。書けるようになったら知らせる。保存は自動ではしない。
    pub(crate) fn wait_to_save(
        &mut self,
        doc_id: u64,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let started = self.sharing.waiting.is_none();
        self.sharing.waiting = Some(Waiting { doc_id, path, free: false });
        cx.notify();
        if !started {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(RETRY).await;
                let Ok(Some(path)) = this.update(cx, |root, _| {
                    let open = |w: &Waiting| root.workspace.doc_index_by_id(w.doc_id).is_some();
                    if !root.sharing.waiting.as_ref().is_some_and(open) {
                        root.sharing.waiting = None;
                    }
                    root.sharing.waiting.as_ref().map(|waiting| waiting.path.clone())
                }) else {
                    break;
                };
                let asked = path.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { rust_crisp_sheet_io::file::is_free(&asked) });
                let free = task.await;
                let _ = this.update(cx, |root, cx| {
                    if let Some(waiting) = &mut root.sharing.waiting
                        && waiting.path == path
                        && waiting.free != free
                    {
                        waiting.free = free;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// 下端の帯に出す、保存の待ち。
    pub(crate) fn waiting_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let waiting = self.sharing.waiting.as_ref()?;
        let name = waiting.path.file_name().unwrap_or_default().to_string_lossy();
        let text = if waiting.free {
            format!("{name} に保存できるようになりました")
        } else {
            format!(
                "{name} をほかのアプリが開いているため、まだ保存していません。空いたら知らせます"
            )
        };
        let doc_id = waiting.doc_id;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_w_0()
                .text_size(px(12.))
                .child(div().min_w_0().truncate().text_color(theme.sub).child(text))
                .when(waiting.free, |d| {
                    d.child(link("waiting-save", "保存", &theme).on_click(cx.listener(
                        move |this, _, window, cx| this.start_save_doc(doc_id, false, window, cx),
                    )))
                })
                .child(link("waiting-close", "閉じる", &theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.sharing.waiting = None;
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }

    // ---- 統合の後 ----

    /// 取り込んだ変更に合わせて、選択と、保存中に打った文字の場所を直す。
    /// 相手が消したために、入れられなくなった入力の数を返す。
    pub(crate) fn follow_merge(
        &mut self,
        doc_id: u64,
        old_names: &[String],
        taken: &Taken,
    ) -> usize {
        if !taken.any {
            return 0;
        }
        let Some(index) = self.workspace.doc_index_by_id(doc_id) else { return 0 };
        let doc = &mut self.workspace.docs[index];
        let names: Vec<String> =
            doc.read_book(|b| b.sheet_names().map(str::to_owned).collect()).unwrap_or_default();
        let now_at = |sheet: usize| {
            let old = old_names.get(sheet)?;
            names.iter().position(|name| name == old)
        };
        let place = |sheet: usize, at: Pos| -> Option<(usize, Pos)> {
            Some((
                now_at(sheet)?,
                rust_crisp_sheet_io::merge::place_after(&taken.moved, sheet, at)?,
            ))
        };
        // 相手がシートを足していれば、シートごとの表示の状態も並べ直す。
        let mut views = vec![crate::grid::document::SheetView::default(); names.len()];
        for (sheet, mut view) in std::mem::take(&mut doc.sheets).into_iter().enumerate() {
            let Some(now) = now_at(sheet) else { continue };
            if let Some((_, at)) = place(sheet, view.selection.active)
                && at != view.selection.active
            {
                view.selection.move_to(at);
            }
            views[now] = view;
        }
        doc.active_sheet = now_at(doc.active_sheet).unwrap_or(0);
        doc.sheets = views;
        doc.sync_sheet_views();
        doc.sync_sizes();
        doc.sync_revision();
        let mut lost = 0;
        self.workspace.pending_commits.retain_mut(|pending| {
            if pending.doc_id != doc_id {
                return true;
            }
            let found = place(pending.sheet, pending.cell);
            match found {
                Some((sheet, cell)) => (pending.sheet, pending.cell) = (sheet, cell),
                None => lost += 1,
            }
            found.is_some()
        });
        if let Some(editing) = &mut self.workspace.editing
            && editing.doc_id == doc_id
            && let Some((sheet, cell)) = place(editing.sheet, editing.cell)
        {
            (editing.sheet, editing.cell) = (sheet, cell);
        }
        self.workspace.hidden_cache.invalidate();
        lost
    }

    // ---- 確かめる画面 ----

    /// 同じ所を両方が変えたとき、どちらを使うか選んでもらう。
    pub(crate) fn conflicts_dialog(
        &self,
        save: PendingSave,
        conflicts: &[Conflict],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_save(cx));
        let picks = &self.sharing.picks;
        let left = picks.iter().filter(|pick| pick.is_none()).count();
        let all = |pick: Pick| !picks.is_empty() && picks.iter().all(|p| *p == Some(pick));
        let several = conflicts.iter().any(|c| c.sheet != conflicts[0].sheet);
        let rows = conflicts.iter().enumerate().take(ROWS).map(|(i, conflict)| {
            let mut place = match conflict.at {
                Some(at) => at.to_string(),
                None => conflict.what.clone(),
            };
            if several && !conflict.sheet.is_empty() {
                place = format!("{}!{place}", conflict.sheet);
            }
            let label = |who: &str, text: &str| {
                if conflict.at.is_some() { format!("{who}：{text}") } else { who.to_owned() }
            };
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(place))
                        .when(conflict.at.is_some(), |d| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(theme.sub)
                                    .child(format!("変更前：{}", one_line(&conflict.before))),
                            )
                        }),
                )
                .child(
                    choices(2).children(
                        [
                            ("自分", &conflict.mine, Pick::Mine),
                            ("相手", &conflict.theirs, Pick::Theirs),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(n, (who, text, pick))| {
                            let on = picks.get(i).copied().flatten() == Some(pick);
                            chip(("conflict", i * 2 + n), label(who, &one_line(text)), on, &theme)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(slot) = this.sharing.picks.get_mut(i) {
                                        *slot = Some(pick);
                                    }
                                    cx.notify();
                                }))
                        }),
                    ),
                )
        });
        let bulk = [("すべて自分", Pick::Mine), ("すべて相手", Pick::Theirs)];
        let bulk = choices(2).children(bulk.into_iter().enumerate().map(|(n, (name, pick))| {
            chip(("conflict-all", n), name, all(pick), &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.sharing.picks.fill(Some(pick));
                    cx.notify();
                },
            ))
        }));
        let hidden = conflicts.len().saturating_sub(ROWS);
        let ready = left == 0;
        centered(
            "confirm-conflicts",
            sheet("confirm-conflicts-card", "同じ所を、ほかの人も変えています", &theme, close)
                .gap(px(16.))
                .child(
                    div().text_color(theme.sub).child(
                        "どちらの内容を使うか選んでください。ほかの変更は、両方とも残ります。",
                    ),
                )
                .child(bulk)
                .child(
                    div()
                        .id("conflict-list")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .children(rows)
                        .when(hidden > 0, |d| {
                            d.child(quiet(
                                format!("ほかに{hidden}か所あります。上の「すべて」で選べます"),
                                theme.sub,
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.))
                        .when(!ready, |d| {
                            d.child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(theme.sub)
                                    .child(format!("残り{left}か所")),
                            )
                        })
                        .child(
                            button("conflict-cancel", "キャンセル", false, &theme)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_save(cx))),
                        )
                        .child(
                            button("conflict-save", "保存", ready, &theme)
                                .when(!ready, |d| d.opacity(0.5))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.sharing.picks.iter().all(Option::is_some) {
                                        this.accept_save(save.clone(), window, cx);
                                    }
                                })),
                        ),
                ),
        )
    }

    /// 選んだほうを、保存の答えに足す。
    pub(crate) fn picked(&mut self, conflicts: Vec<Conflict>, consent: &mut SaveConsent) {
        let picks = std::mem::take(&mut self.sharing.picks);
        let answers = conflicts.into_iter().zip(picks);
        consent.picks.extend(answers.filter_map(|(conflict, pick)| Some((conflict, pick?))));
    }

    /// 安全に統合できないとき。相手の変更を見せ、自分の内容を別の名前で残してもらう。
    pub(crate) fn cannot_merge_dialog(
        &self,
        save: PendingSave,
        (reason, kept, theirs): (&str, bool, &[Difference]),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_save(cx));
        let doc_id = save.doc_id;
        let several = theirs.iter().any(|d| d.sheet != theirs[0].sheet);
        let rows = theirs.iter().take(ROWS).map(|found| {
            let place = if several {
                format!("{}!{}", found.sheet, found.at)
            } else {
                found.at.to_string()
            };
            div()
                .flex()
                .gap(px(8.))
                .text_size(px(12.))
                .child(div().flex_none().w(px(72.)).truncate().child(place))
                .child(div().min_w_0().truncate().text_color(theme.sub).child(format!(
                    "{} → {}",
                    shown(&found.before),
                    shown(&found.after)
                )))
        });
        let note = if kept {
            "自分の内容は、版に残しました。ファイルは変わっていません。"
        } else {
            "ファイルは変わっていません。自分の内容は、別の名前で保存できます。"
        };
        centered(
            "cannot-merge",
            sheet("cannot-merge-card", "自動では合わせられません", &theme, close)
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_color(theme.sub)
                        .child(div().child(format!("{reason}。")))
                        .child(div().child(note)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("相手の変更"))
                        .child(
                            div()
                                .id("their-changes")
                                .max_h(px(220.))
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .children(rows)
                                .when(theirs.is_empty(), |d| {
                                    d.child(quiet("セルの内容は同じです", theme.sub))
                                })
                                .when(theirs.len() > ROWS, |d| {
                                    d.child(quiet("ほかにもあります", theme.sub))
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("merge-cancel", "キャンセル", false, &theme)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_save(cx))),
                        )
                        .child(
                            button("merge-overwrite", "相手の変更を消して上書き", false, &theme)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.accept_save(save.clone(), window, cx);
                                })),
                        )
                        .child(button("merge-other", "別の名前で保存", true, &theme).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.confirm_save = None;
                                this.start_save_doc(doc_id, true, window, cx);
                                cx.notify();
                            }),
                        )),
                ),
        )
    }

    /// 保存できた後の知らせ。
    pub(crate) fn saved_notice(taken: &Taken) -> String {
        match (taken.any, taken.count) {
            (false, _) => "保存しました".to_owned(),
            (true, 0) => "ほかの人の変更と合わせて、保存しました".to_owned(),
            (true, count) => format!("ほかの人の変更（{count}か所）と合わせて、保存しました"),
        }
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}
