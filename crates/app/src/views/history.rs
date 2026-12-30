//! 操作盤の「履歴」（N5 の変更履歴と、N7 の版）。

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use gpui::{
    AnyElement, ClickEvent, Context, Entity, Focusable as _, FontWeight, Role, Window, div,
    prelude::*, px,
};
use rust_crisp_sheet_core::{Cell, Content, Pos, Value, date, format, merged};
use rust_crisp_sheet_io::diff::Difference;
use rust_crisp_sheet_io::journal::{Journal, Moves, Query, Record};
use rust_crisp_sheet_io::side::Side;
use rust_crisp_sheet_io::versions::{self, Version};
use rust_crisp_sheet_io::{Error, Watch};

use crate::files::{FileJob, JobKind};
use crate::grid::sections::{Group, Section};
use crate::grid::state::EditKey;
use crate::history::{self, Keeping};
use crate::input::{Changed, TextInput};
use crate::log;
use crate::views::panels::{chip, section_title};
use crate::views::rail::{stack, wide_button};
use crate::views::{PendingSave, Root, centered, sheet};
use crate::widgets::{button, choices, input_box, link, switch};

/// 一覧に一度に出す数。
const PAGE: usize = 200;
/// 期間の選択肢。日数の `Some(0)` は今日。
const PERIODS: [(&str, Option<u64>); 4] =
    [("すべて", None), ("今日", Some(0)), ("7日", Some(7)), ("30日", Some(30))];

/// どのブックの履歴か。
type Key = (u64, Option<PathBuf>);

/// 読み込んだ履歴と版。
struct Loaded {
    side: Side,
    journal: Journal,
    versions: Vec<Version>,
}

/// 選んだ版の使い方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VersionUse {
    /// 今の表と比べる。
    WithNow,
    /// 1つ前の版と比べる。
    WithPrevious,
    /// その版に戻す。
    Return,
}

/// 「履歴」の操作盤の状態。
#[derive(Default)]
pub(crate) struct HistoryView {
    key: Option<Key>,
    loading: Option<Key>,
    /// ファイルの側が変わったので、読み直す。
    pub stale: bool,
    /// 残していなければ `None`。
    loaded: Option<Loaded>,
    trouble: Option<String>,
    user: Option<String>,
    period: usize,
    only_cell: bool,
    pages: usize,
    version_pages: usize,
    picked: Option<Version>,
    naming: bool,
    /// 選んだ版を比べた結果。
    differences: Option<Vec<Difference>>,
}

#[cfg(test)]
impl HistoryView {
    /// 読み込んだ、保存の回数と版の数。
    pub fn counts(&self) -> Option<(usize, usize)> {
        self.loaded.as_ref().map(|loaded| (loaded.journal.records.len(), loaded.versions.len()))
    }

    /// 一番古い版を選ぶ。
    pub fn pick_last(&mut self, cx: &mut Context<Root>) {
        self.picked = self.loaded.as_ref().and_then(|loaded| loaded.versions.last().cloned());
        cx.notify();
    }

    pub fn found(&self) -> Option<usize> {
        self.differences.as_ref().map(Vec::len)
    }
}

impl Root {
    /// 保存と記録に使う、名前と断ったフォルダ。
    pub(crate) fn keeping(&self) -> Keeping {
        let user = self.settings.user_name();
        Keeping {
            writer: format!("{user}@{}", crate::system::computer()),
            user,
            declined: self.settings.declined.clone(),
        }
    }

    pub(crate) fn on_user_input_changed(
        &mut self,
        input: &Entity<TextInput>,
        _: &Changed,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.user = input.read(cx).text().replace(char::is_control, "");
        self.remember_view(cx);
    }

    /// 名前の入力欄でのキー。扱ったら `true`。
    pub(crate) fn on_history_key(
        &mut self,
        key: EditKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let focused = |input: &Entity<TextInput>| input.focus_handle(cx).is_focused(window);
        let naming = focused(&self.version_input);
        if !naming && !focused(&self.user_input) {
            return false;
        }
        if self.version_input.read(cx).is_composing() || self.user_input.read(cx).is_composing() {
            return true;
        }
        match key {
            EditKey::Enter { .. } if naming => self.name_version(window, cx),
            EditKey::Enter { .. } | EditKey::Escape => {
                self.history.naming = false;
                window.focus(&self.grid_focus, cx);
                cx.notify();
            }
            _ => {}
        }
        true
    }

    // ---- 読み込み ----

    /// 開いているブックの履歴を、裏で読む。描くたびには読まない。
    pub(crate) fn settle_history(&mut self, cx: &mut Context<Self>) {
        if self.settings.section != Some(Section::History) {
            return;
        }
        let doc = self.workspace.doc();
        let key = (doc.id, doc.path.clone());
        let view = &mut self.history;
        if view.loading.as_ref() == Some(&key) || (view.key.as_ref() == Some(&key) && !view.stale) {
            return;
        }
        if view.key.as_ref() != Some(&key) {
            *view = HistoryView::default();
        }
        view.stale = false;
        view.loading = Some(key.clone());
        let keeping = self.keeping();
        let path = key.1.clone();
        let task = cx.background_executor().spawn(async move {
            let Some(side) = path.and_then(|path| keeping.side(&path)) else { return Ok(None) };
            let journal = Journal::read(&side)?;
            let versions = versions::list(&side)?;
            Ok::<_, Error>(Some(Loaded { side, journal, versions }))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |root, cx| {
                let view = &mut root.history;
                if view.loading.as_ref() != Some(&key) {
                    return;
                }
                view.loading = None;
                view.key = Some(key);
                match result {
                    Ok(loaded) => (view.loaded, view.trouble) = (loaded, None),
                    Err(error) => {
                        log::failed("変更履歴", &error);
                        (view.loaded, view.trouble) = (None, Some(error.to_string()));
                    }
                }
                let kept = view.loaded.as_ref().map_or(&[][..], |loaded| &loaded.versions);
                if view.picked.as_ref().is_some_and(|picked| !kept.contains(picked)) {
                    view.picked = None;
                    view.differences = None;
                    view.naming = false;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 開いたファイルに、前の保存の後のほかのアプリの変更があれば、裏で残す。
    pub(crate) fn look_for_outside_changes(&self, cx: &mut Context<Self>) {
        let Some(path) = self.workspace.doc().path.clone() else { return };
        let keeping = self.keeping();
        let task = cx.background_executor().spawn(async move {
            history::with_room(move || history::note_outside(&path, &keeping, &Watch::default()))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |root, cx| match result {
                Ok(false) => {}
                Ok(true) => {
                    root.history.stale = true;
                    cx.notify();
                }
                Err(error) => log::failed("変更履歴", &error),
            });
        })
        .detach();
    }

    /// 今のブックのフォルダに、履歴と版を残し始める。
    fn start_history(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.workspace.doc().path.clone() else { return };
        if let Some(folder) = path.parent() {
            self.settings.decline_history(folder, false);
            self.remember_view(cx);
        }
        let task = cx.background_executor().spawn(async move { history::start(&path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |root, cx| {
                if let Err(error) = result {
                    log::failed("変更履歴", &error);
                    root.workspace.set_error(error.to_string());
                }
                root.history.stale = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// このフォルダでは、もう残さない。残してあるものは消さない。
    fn stop_history(&mut self, cx: &mut Context<Self>) {
        let path = self.workspace.doc().path.clone();
        if let Some(folder) = path.as_deref().and_then(|path| path.parent()) {
            self.settings.decline_history(folder, true);
            self.remember_view(cx);
        }
        self.history.stale = true;
        cx.notify();
    }

    // ---- 確認の画面 ----

    pub(crate) fn history_dialog(&self, save: PendingSave, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let close = cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_save(cx));
        let refused = save.clone();
        centered(
            "confirm-history",
            sheet("confirm-history-card", "変更履歴と版を残しますか？", &theme, close)
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_color(theme.sub)
                        .child(
                            div()
                                .child("このフォルダに、隠しフォルダ .RustCrispSheet を作ります。"),
                        )
                        .child(div().child("中には、セルの内容が入ります。")),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("history-refuse", "残さない", false, &theme).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.save_without_history(refused.clone(), window, cx);
                            }),
                        ))
                        .child(button("history-accept", "残す", true, &theme).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.accept_save(save.clone(), window, cx);
                            }),
                        )),
                ),
        )
    }

    /// 「残さない」を選んだ。フォルダを覚えて、保存は続ける。
    pub(crate) fn save_without_history(
        &mut self,
        save: PendingSave,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_save = None;
        if let Some(folder) = save.path.parent() {
            self.settings.decline_history(folder, true);
            self.remember_view(cx);
        }
        let mut consent = save.consent;
        consent.history = Some(false);
        self.save_to_path(save.doc_id, save.path, consent, window, cx);
    }

    // ---- 操作 ----

    /// 最後に保存した後の、行・列・シートの増減。裏で使っている間は `None`。
    fn moves(&self) -> Option<Moves> {
        let file = self.workspace.doc().shared_file();
        let file = file.try_lock().ok()?;
        Some(Moves::new(file.base_sheets(), &file.book.structures()))
    }

    /// 履歴の場所（最後に保存した時点）を、今の表のシートの番号とセルにする。
    fn place_now(&self, sheet: &str, at: Pos) -> Option<(usize, Pos)> {
        let (sheet, at) = self.moves()?.forward(sheet, at)?;
        let index = self.workspace.doc().read_book(|book| book.sheet_index(&sheet)).flatten()?;
        Some((index, at))
    }

    fn show_place(
        &mut self,
        place: Option<(usize, Pos)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match place {
            Some((sheet, at)) => match self.workspace.jump_to(sheet, at) {
                Ok(()) => self.finish_edit_and_focus_grid(window, cx),
                Err(error) => self.workspace.set_error(error.to_string()),
            },
            None => self.workspace.set_info("このセルは、今の表にありません"),
        }
        cx.notify();
    }

    /// 1つのセルだけを、変更の前の内容に戻す。普通の編集なので、元に戻せる。
    pub(crate) fn revert_change(
        &mut self,
        record: usize,
        entry: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.try_revert(record, entry) {
            self.workspace.set_error(error);
        } else {
            self.finish_edit_and_focus_grid(window, cx);
        }
        cx.notify();
    }

    fn try_revert(&mut self, record: usize, entry: usize) -> Result<(), String> {
        self.workspace.commit_before_action().map_err(|error| error.to_string())?;
        let gone = || "このセルは、今の表にありません".to_owned();
        let journal = &self.history.loaded.as_ref().ok_or_else(gone)?.journal;
        let (place, before) = journal.place(record, entry).ok_or_else(gone)?;
        let moved = self
            .workspace
            .doc()
            .read_book(|book| !book.structures().is_empty())
            .ok_or("読み書きが終わってから、もう一度選んでください")?
            || journal.records[record + 1..].iter().any(|later| !later.structures.is_empty());
        if moved && matches!(before.content, Content::Formula(_)) {
            // 数式の参照は当時の場所を指すので、そのまま戻すと別のセルを計算する。
            return Err(
                "後で行や列が動いたので、この数式だけは戻せません。版から戻してください".to_owned()
            );
        }
        let before = before.clone();
        let (sheet, at) = self.place_now(&place.0, place.1).ok_or_else(gone)?;
        self.workspace.jump_to(sheet, at).map_err(|error| error.to_string())?;
        let doc = self.workspace.doc_mut();
        if doc.read_book(|book| merged::origin(book.merges(sheet), at) != at).unwrap_or(false) {
            return Err("結合したセルの中にあるので、戻せません".to_owned());
        }
        doc.write_book(|book| book.set_cells(sheet, "内容を戻す", vec![(at, before)]))
            .ok_or("読み書きが終わってから、もう一度選んでください")?
            .map_err(|error| error.to_string())
    }

    fn pick_version(&mut self, version: Version, cx: &mut Context<Self>) {
        let view = &mut self.history;
        let again = view.picked.as_ref() == Some(&version);
        view.picked = (!again).then_some(version);
        view.differences = None;
        view.naming = false;
        cx.notify();
    }

    fn start_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.history.picked.as_ref().and_then(|v| v.name.clone()).unwrap_or_default();
        self.history.naming = true;
        self.version_input.update(cx, |input, cx| input.set_text_silent(&name, true, window, cx));
        window.focus(&self.version_input.focus_handle(cx), cx);
        cx.notify();
    }

    fn name_version(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.naming = false;
        window.focus(&self.grid_focus, cx);
        cx.notify();
        let name = self.version_input.read(cx).text().trim().to_owned();
        let (Some(loaded), Some(version)) = (&self.history.loaded, self.history.picked.clone())
        else {
            return;
        };
        let side = loaded.side.clone();
        let task = cx.background_executor().spawn(async move {
            versions::rename(&side, &version, (!name.is_empty()).then_some(name.as_str()))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |root, cx| {
                match result {
                    Ok(version) => {
                        if let Some(loaded) = &mut root.history.loaded
                            && let Some(old) =
                                loaded.versions.iter_mut().find(|old| old.is_same(&version))
                        {
                            old.clone_from(&version);
                            root.history.picked = Some(version);
                        }
                        root.history.stale = true;
                    }
                    Err(error) => root.workspace.set_error(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 選んだ版を比べる。または、その版に戻す。
    pub(crate) fn use_version(
        &mut self,
        how: VersionUse,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(loaded), Some(version)) = (&self.history.loaded, self.history.picked.clone())
        else {
            return;
        };
        let side = loaded.side.clone();
        let mut older = loaded.versions.iter().skip_while(|kept| **kept != version).skip(1);
        let previous = older.next().cloned();
        let Some(path) = self.workspace.doc().path.clone() else { return };
        if self.file_job.is_some() || self.workspace.commit_before_action().is_err() {
            self.workspace.set_info("読み書きが終わってから、もう一度選んでください");
            cx.notify();
            return;
        }
        let doc = self.workspace.doc();
        let (doc_id, sheet, shared) = (doc.id, doc.active_sheet, doc.shared_file());
        let user = self.settings.user_name();
        let job = FileJob::new(JobKind::Open, path.clone());
        let watch = job.watch.clone();
        self.file_job = Some(job);
        self.workspace.clear_notice();
        cx.notify();
        let run = move || {
            let file = shared
                .lock()
                .map_err(|_| Error::Damaged("ブックの状態が壊れています".to_owned()))?;
            let revision = file.book.revision();
            Ok::<_, Error>(match (how, previous) {
                (VersionUse::Return, _) => {
                    let old = history::go_back(&file, sheet, &side, &version, &user, &watch)?;
                    (revision, Some(old), Vec::new())
                }
                (VersionUse::WithPrevious, Some(previous)) => {
                    let found = history::compare_versions(
                        &side,
                        &previous,
                        &version,
                        &path,
                        file.csv_style(),
                        &watch,
                    )?;
                    (revision, None, found)
                }
                _ => {
                    let found = history::compare_version(&file, &side, &version, &path, &watch)?;
                    (revision, None, found)
                }
            })
        };
        let task = cx.background_executor().spawn(async move { history::with_room(run) });
        self.poll_progress(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.file_job = None;
                let now = root.workspace.doc_index_by_id(doc_id);
                let now = now.map(|index| root.workspace.docs[index].current_revision());
                match result {
                    Ok((_, None, found)) => {
                        if root.workspace.doc().id == doc_id {
                            root.history.differences = Some(found);
                        }
                    }
                    // 読んでいる間に編集されたものは、置き換えない。
                    Ok((revision, Some(_), _))
                        if root.workspace.is_editing()
                            || now != Some(revision)
                            || root
                                .workspace
                                .pending_commits
                                .iter()
                                .any(|p| p.doc_id == doc_id) =>
                    {
                        root.workspace.set_error("戻す間に変更されたので、戻しませんでした");
                    }
                    Ok((_, Some(file), _)) => {
                        root.workspace.replace_book(doc_id, file);
                        root.keeper.close(doc_id);
                        root.sync_inputs(window, cx);
                        window.focus(&root.grid_focus, cx);
                        root.workspace
                            .set_info("版の内容に戻しました。保存すると、ファイルに入ります");
                    }
                    Err(error) => {
                        log::failed("版", &error);
                        root.workspace.set_error(error.to_string());
                    }
                }
                root.history.stale = true;
                let _ = root.flush_pending_inputs(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ---- 描画 ----

    pub(crate) fn history_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let doc = self.workspace.doc();
        let note = |text: String| {
            div()
                .py(px(8.))
                .text_size(px(12.5))
                .text_color(theme.sub)
                .child(text)
                .into_any_element()
        };
        if doc.path.is_none() {
            return vec![note("保存すると、履歴を残せます".to_owned())];
        }
        let view = &self.history;
        if view.key.as_ref() != Some(&(doc.id, doc.path.clone())) {
            return vec![note("読み込んでいます".to_owned())];
        }
        if let Some(trouble) = &view.trouble {
            return vec![note(trouble.clone())];
        }
        let sharing = self.group(Group::Sharing, |this, _| Some(this.sharing_group()), cx);
        let Some(loaded) = &view.loaded else {
            return vec![
                sharing,
                stack("history-off")
                    .py(px(8.))
                    .child(
                        wide_button("history-start", "変更履歴と版を残す", &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.start_history(cx))),
                    )
                    .into_any_element(),
            ];
        };
        let mut all = Vec::new();
        all.extend(self.last_change(loaded));
        all.push(sharing);
        all.push(self.group(Group::Changes, |this, cx| this.changes_group(cx), cx));
        all.push(self.group(Group::Versions, |this, cx| this.versions_group(cx), cx));
        all.push(
            div()
                .py(px(8.))
                .child(
                    link("history-stop", "このフォルダでは残さない", &theme)
                        .text_size(px(12.))
                        .on_click(cx.listener(|this, _, _, cx| this.stop_history(cx))),
                )
                .into_any_element(),
        );
        all
    }

    /// 選んでいるセルの、最後に保存した時点での場所。
    fn cell_then(&self) -> Option<(String, Pos)> {
        let doc = self.workspace.doc();
        let at = self.workspace.active_cell();
        let sheet = doc.active_sheet;
        let name = doc.read_book(|book| book.sheet_names().nth(sheet).map(str::to_owned));
        self.moves()?.back(&name.flatten()?, at)
    }

    /// 選んでいるセルを、最後に変えた人と日時。
    fn last_change(&self, loaded: &Loaded) -> Option<AnyElement> {
        let (sheet, at) = self.cell_then()?;
        let last = loaded.journal.last(&sheet, at)?;
        let record = &loaded.journal.records[last.record];
        let theme = self.theme;
        Some(
            div()
                .py(px(8.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(section_title("このセルの最後の変更", &theme))
                .child(div().text_size(px(13.)).truncate().child(heading(record)))
                .into_any_element(),
        )
    }

    fn changes_group(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let view = &self.history;
        let journal = &view.loaded.as_ref()?.journal;
        let users = journal.users();
        let moves = self.moves().unwrap_or_default();
        let limit = PAGE * (view.pages + 1);
        let place = view.only_cell.then(|| self.cell_then());
        let items = if place == Some(None) {
            Vec::new()
        } else {
            let query = Query {
                sheet_cell: place.flatten(),
                user: view.user.clone(),
                since: PERIODS[view.period.min(PERIODS.len() - 1)].1.and_then(since),
                until: None,
            };
            journal.find(&query, limit + 1)
        };
        let several = self.workspace.doc().sheets.len() > 1;
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut group = None;
        for item in items.iter().take(limit) {
            let record = &journal.records[item.record];
            let entry = &record.entries[item.entry];
            if group != Some((record.time, &record.user)) {
                group = Some((record.time, &record.user));
                rows.push(
                    div()
                        .pt(px(8.))
                        .text_size(px(12.))
                        .text_color(theme.sub)
                        .truncate()
                        .child(heading(record))
                        .into_any_element(),
                );
            }
            let now = item.now.as_ref().and_then(|(sheet, at)| moves.forward(sheet, *at));
            let (sheet, at) = now.clone().unwrap_or_else(|| (entry.sheet.clone(), entry.at));
            let place = if several { format!("{sheet}!{at}") } else { at.to_string() };
            let place = if now.is_some() { place } else { format!("{place}（今はない）") };
            let what = format!("{} → {}", shown(&entry.before), shown(&entry.after));
            let (record, index) = (item.record, item.entry);
            let revert = now.is_some().then(|| {
                link(("history-revert", rows.len()), "戻す", &theme)
                    .flex_none()
                    .text_size(px(12.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.revert_change(record, index, window, cx);
                    }))
            });
            let title = format!("{place}  {}", entry.label);
            rows.push(self.place_row(("history-row", rows.len()), title, what, now, revert, cx));
        }
        if items.len() > limit {
            rows.push(
                link("history-more", "さらに表示", &theme)
                    .py(px(6.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.history.pages += 1;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if items.is_empty() {
            rows.push(quiet("変更はありません", theme.sub));
        }
        Some(
            stack("history-changes")
                .child(choices(4).children(PERIODS.iter().enumerate().map(|(i, (name, _))| {
                    chip(("history-period", i), *name, view.period == i, &theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.history.period = i;
                            this.history.pages = 0;
                            cx.notify();
                        }),
                    )
                })))
                .when(users.len() > 1, |d| {
                    let everyone = std::iter::once(None);
                    let names = users.iter().map(|name| Some((*name).to_owned()));
                    d.child(choices(2).children(everyone.chain(names).enumerate().map(
                        |(i, user)| {
                            let name = user.clone().unwrap_or_else(|| "全員".to_owned());
                            chip(("history-user", i), name, view.user == user, &theme).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.history.user.clone_from(&user);
                                    this.history.pages = 0;
                                    cx.notify();
                                }),
                            )
                        },
                    )))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(px(13.)).child("選んだセルだけ"))
                        .child(
                            switch("history-cell", "選んだセルだけ", view.only_cell, &theme)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.history.only_cell = !this.history.only_cell;
                                    this.history.pages = 0;
                                    cx.notify();
                                })),
                        ),
                )
                .child(div().flex().flex_col().gap(px(2.)).children(rows))
                .into_any_element(),
        )
    }

    /// 場所と内容の1行。`place` があれば、押すとそこへ移る。
    fn place_row(
        &self,
        id: (&'static str, usize),
        title: String,
        what: String,
        place: Option<(String, Pos)>,
        action: Option<gpui::Stateful<gpui::Div>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let hover = theme.ink(0.05);
        div()
            .id(id)
            .aria_label(format!("{title} {what}"))
            .mx(px(-6.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .map(|row| match place {
                Some((sheet, at)) => {
                    row.role(Role::Button).cursor_pointer().hover(move |s| s.bg(hover)).on_click(
                        cx.listener(move |this, _, window, cx| {
                            let book = this.workspace.doc();
                            let index = book.read_book(|book| book.sheet_index(&sheet)).flatten();
                            this.show_place(index.map(|index| (index, at)), window, cx);
                        }),
                    )
                }
                None => row.opacity(0.55),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_size(px(12.5)).child(title))
                    .child(div().truncate().text_size(px(11.5)).text_color(theme.sub).child(what)),
            )
            .children(action)
            .into_any_element()
    }

    fn versions_group(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let view = &self.history;
        let versions = &view.loaded.as_ref()?.versions;
        let hover = theme.ink(0.05);
        let limit = PAGE * (view.version_pages + 1);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (i, version) in versions.iter().take(limit).enumerate() {
            let picked = view.picked.as_ref() == Some(version);
            let who = format!("{}  {}", moment(version.time), version.user);
            let (title, sub) = match &version.name {
                Some(name) => (name.clone(), Some(who)),
                None => (who, None),
            };
            let target = version.clone();
            rows.push(
                div()
                    .id(("version", i))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .aria_expanded(picked)
                    .mx(px(-6.))
                    .px(px(6.))
                    .py(px(5.))
                    .rounded(px(8.))
                    .flex()
                    .flex_col()
                    .cursor_pointer()
                    .when(picked, |d| d.bg(theme.ink(0.08)))
                    .when(!picked, |d| d.hover(move |s| s.bg(hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_version(target.clone(), cx);
                    }))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .when(sub.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(title),
                    )
                    .children(sub.map(|sub| {
                        div().truncate().text_size(px(11.5)).text_color(theme.sub).child(sub)
                    }))
                    .into_any_element(),
            );
            if picked {
                rows.push(self.version_actions(cx));
            }
        }
        if versions.len() > limit {
            rows.push(
                link("versions-more", "さらに表示", &theme)
                    .py(px(6.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.history.version_pages += 1;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        if versions.is_empty() {
            rows.push(quiet("保存すると、版が残ります", theme.sub));
        }
        Some(div().flex().flex_col().gap(px(2.)).children(rows).into_any_element())
    }

    /// 選んだ版でできること。
    fn version_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let view = &self.history;
        let several = self.workspace.doc().sheets.len() > 1;
        let oldest = view.loaded.as_ref().and_then(|loaded| loaded.versions.last());
        let is_oldest = oldest == view.picked.as_ref();
        stack("version-actions")
            .py(px(6.))
            .child(
                choices(2)
                    .child(
                        button("version-name", "名前を付ける", false, &theme).px(px(8.)).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.start_naming(window, cx);
                            }),
                        ),
                    )
                    .child(
                        button("version-compare", "今の表と比べる", false, &theme)
                            .px(px(8.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.use_version(VersionUse::WithNow, window, cx);
                            })),
                    ),
            )
            .when(!is_oldest, |d| {
                d.child(wide_button("version-previous", "1つ前の版と比べる", &theme).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.use_version(VersionUse::WithPrevious, window, cx);
                    }),
                ))
            })
            .child(wide_button("version-return", "この版に戻す", &theme).on_click(
                cx.listener(|this, _, window, cx| this.use_version(VersionUse::Return, window, cx)),
            ))
            .when(view.naming, |d| {
                d.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(input_box(&self.version_input, &theme, cx))
                        .child(button("version-name-set", "付ける", false, &theme).on_click(
                            cx.listener(|this, _, window, cx| this.name_version(window, cx)),
                        )),
                )
            })
            .when_some(view.differences.as_ref(), |d, found| {
                let rows = found.iter().take(PAGE).enumerate().map(|(i, found)| {
                    let place = (found.sheet.clone(), found.at);
                    let title = if several {
                        format!("{}!{}", place.0, place.1)
                    } else {
                        place.1.to_string()
                    };
                    let what = format!("{} → {}", shown(&found.before), shown(&found.after));
                    self.place_row(("version-row", i), title, what, Some(place), None, cx)
                });
                let rows: Vec<_> = rows.collect();
                let title = match found.len() {
                    0 => "セルの内容は同じです".to_owned(),
                    count if count > PAGE => {
                        format!("{count} 個のセルが違います（先頭の {PAGE} 個）")
                    }
                    count => format!("{count} 個のセルが違います"),
                };
                d.child(quiet(title, theme.sub)).children(rows)
            })
            .into_any_element()
    }
}

pub(super) fn quiet(
    text: impl Into<gpui::SharedString>,
    color: impl Into<gpui::Hsla>,
) -> AnyElement {
    div()
        .py(px(4.))
        .text_size(px(12.))
        .text_color(color.into())
        .child(text.into())
        .into_any_element()
}

fn heading(record: &Record) -> String {
    format!("{}  {}", record.user, moment(record.time))
}

/// 一覧に出すセルの内容。長いものと改行は縮める。
pub(super) fn shown(cell: &Cell) -> String {
    let form = cell.format.as_deref();
    let text = match &cell.content {
        Content::Empty => "空".to_owned(),
        Content::Number(number) => format::display(&Value::Number(*number), form),
        Content::Text(text) | Content::Formula(text) => text.clone(),
        Content::Bool(on) => format::display(&Value::Bool(*on), form),
        Content::Error(kind) => kind.to_string(),
        Content::Kept(kept) => kept.text.clone(),
    };
    let mut short: String =
        text.chars().take(60).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if text.chars().nth(60).is_some() {
        short.push('…');
    }
    short
}

/// 端末の時計での日時。今年なら、年を省く。
fn moment(time: SystemTime) -> String {
    // 表示は分まで。割り切れない秒の誤差で、1分前に見えないようにする。
    let secs = versions::local_secs(time).div_euclid(60) * 60 + 1;
    let serial = Value::Number(25_569. + secs as f64 / 86_400.);
    let year = format::display(&serial, Some("yyyy"));
    let form = if year == date::this_year().to_string() { "m/d h:mm" } else { "yyyy/m/d h:mm" };
    format::display(&serial, Some(form))
}

/// `days` 日前の今。0 なら、今日の 0 時。
fn since(days: u64) -> Option<SystemTime> {
    let now = SystemTime::now();
    let back = match days {
        0 => versions::local_secs(now).rem_euclid(86_400) as u64,
        days => days * 86_400,
    };
    now.checked_sub(Duration::from_secs(back))
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;

    #[test]
    fn moments_and_contents_are_short() {
        // 2001-09-09 01:46 UTC。
        let old = moment(UNIX_EPOCH + Duration::from_secs(1_000_000_000));
        assert!(old.starts_with("2001/9/") && old.contains(':'), "{old}");
        assert!(!moment(SystemTime::now()).contains(&date::this_year().to_string()));
        assert!(since(0) <= Some(SystemTime::now()));
        assert_eq!(shown(&Cell::default()), "空");
        assert_eq!(shown(&Content::Text("a\nb".to_owned()).into()), "a b");
        assert_eq!(shown(&Content::Text("あ".repeat(80)).into()).chars().count(), 61);
    }
}
