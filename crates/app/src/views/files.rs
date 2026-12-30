//! 裏でのファイル開閉・複数ブックの順次保存・大きい貼り付け・集計と隠れ行の裏計算。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{ClipboardItem, Context, PathPromptOptions, Window};

use rust_crisp_sheet_io::csv::CsvChoice;
use rust_crisp_sheet_io::{Document as FileDocument, Error, Watch};

use crate::backups;
use crate::files::{self, FileJob, JobKind, SaveConsent, SaveOutcome, SaveQuestion};
use crate::grid::batch::{
    LARGE_PASTE_CELLS, PasteBuilder, PasteControl, SYNC_SUMMARY_CELLS,
    selection_summary_cancelable_visible, snapshot_column_kinds, summary_rect_cells,
};
use crate::grid::fit::fit_rows;
use crate::grid::m4::SYNC_FILTER_ROWS;
use crate::grid::state::{CloseAction, ClosePlan, CloseTarget};
use crate::history::{self, Taken};
use crate::log;
use crate::views::{PendingSave, Root};

impl Root {
    /// 保存の途中。閉じると、書きかけの内容が失われる。
    fn is_saving(&self) -> bool {
        self.file_job.as_ref().is_some_and(|job| job.kind == JobKind::Save)
    }

    /// 窓を閉じる前。未確定の入力を先に確定し、変更のあるブックがあれば確認を出す。
    pub(crate) fn on_should_close(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        self.keep_print_setup();
        if self.force_close {
            return true;
        }
        if self.is_saving() {
            self.workspace.set_info("保存が終わるまで、お待ちください");
            cx.notify();
            return false;
        }
        if !self.commit_note(cx) {
            return false;
        }
        if self.workspace.is_editing() && self.workspace.commit_edit().is_err() {
            cx.notify();
            return false;
        }
        if !self.workspace.has_any_dirty() {
            self.end_backups();
            return true;
        }
        self.confirm_close = Some(CloseTarget::Window);
        cx.notify();
        false
    }

    /// 指定したブック（`doc_id`）を閉じる。未確定の入力を確定してから変更の有無を調べる。
    pub(crate) fn request_close_book(
        &mut self,
        doc_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_saving() {
            self.workspace.set_info("保存が終わるまで、お待ちください");
            cx.notify();
            return;
        }
        if !self.commit_note(cx) {
            return;
        }
        if self.workspace.is_editing() && self.workspace.commit_edit().is_err() {
            cx.notify();
            return;
        }
        if self.workspace.is_doc_dirty_by_id(doc_id) {
            self.confirm_close = Some(CloseTarget::Book(doc_id));
            cx.notify();
            return;
        }
        let _ = self.workspace.close_book_by_id(doc_id, false);
        self.keeper.close(doc_id);
        self.sync_inputs(window, cx);
        window.focus(&self.grid_focus, cx);
        cx.notify();
    }

    /// 確認画面で「保存」を選んだ。変更のあるブックをすべて順に保存する。
    pub(crate) fn begin_save_and_close(
        &mut self,
        target: CloseTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_close = None;
        self.close_plan = Some(ClosePlan::for_target(&self.workspace, target));
        self.advance_close_plan(window, cx);
    }

    fn advance_close_plan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut plan) = self.close_plan.take() else { return };
        match plan.next_action(&self.workspace) {
            CloseAction::SaveBook(doc_id) => {
                if let Some(index) = self.workspace.doc_index_by_id(doc_id) {
                    let _ = self.workspace.switch_book(index);
                    self.sync_inputs(window, cx);
                }
                self.close_plan = Some(plan);
                self.start_save_doc(doc_id, false, window, cx);
            }
            CloseAction::Finish(target) => {
                self.complete_close(target, window, cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn complete_close(
        &mut self,
        target: CloseTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_close = None;
        self.close_plan = None;
        if self.is_saving() {
            self.workspace.set_info("保存が終わるまで、お待ちください");
            cx.notify();
            return;
        }
        match target {
            CloseTarget::Book(doc_id) => {
                let _ = self.workspace.close_book_by_id(doc_id, true);
                self.keeper.close(doc_id);
                self.sync_inputs(window, cx);
                window.focus(&self.grid_focus, cx);
            }
            CloseTarget::Window => {
                self.force_close = true;
                self.end_backups();
                window.remove_window();
            }
        }
    }

    pub(crate) fn start_open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_job.is_some() {
            return;
        }
        if self.workspace.is_editing() && self.workspace.commit_edit().is_err() {
            cx.notify();
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("開くファイルを選ぶ".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |root, window, cx| root.open_path(path, window, cx));
            }
        })
        .detach();
    }

    pub(crate) fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_job.is_some() {
            self.workspace.set_error("ほかの読み書きが終わるまでお待ちください");
            cx.notify();
            return;
        }
        if self.workspace.is_editing() && self.workspace.commit_edit().is_err() {
            cx.notify();
            return;
        }
        if let Some(index) = self.workspace.doc_index_by_path(&path) {
            let _ = self.workspace.switch_book(index);
            self.sync_inputs(window, cx);
            window.focus(&self.grid_focus, cx);
            cx.notify();
            return;
        }
        let job = FileJob::new(JobKind::Open, path.clone());
        let watch = job.watch.clone();
        self.file_job = Some(job);
        self.workspace.clear_notice();
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { FileDocument::open(&path, CsvChoice::default(), &watch) });
        self.poll_progress(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.file_job = None;
                match result {
                    Ok(file) => {
                        let notes = file.notes.join("\n");
                        if let Err(err) = root.workspace.open_book(file) {
                            root.workspace.set_error(err.to_string());
                        } else {
                            root.sync_inputs(window, cx);
                            window.focus(&root.grid_focus, cx);
                            root.look_for_outside_changes(cx);
                            root.look_around(cx);
                            if !notes.is_empty() {
                                root.workspace.set_info(notes);
                            }
                        }
                    }
                    Err(err) => {
                        log::failed("開く", &err);
                        root.workspace.set_error(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// CSV を、選んだ文字コードと区切りで読み直す。
    pub(crate) fn reopen_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(csv) = self.workspace.csv_panel.clone() else { return };
        let Some(index) = self.workspace.doc_index_by_id(csv.doc_id) else { return };
        let Some(path) = self.workspace.docs[index].path.clone() else { return };
        if self.file_job.is_some() || self.workspace.commit_before_action().is_err() {
            return;
        }
        let job = FileJob::new(JobKind::Open, path.clone());
        let watch = job.watch.clone();
        self.file_job = Some(job);
        self.workspace.clear_notice();
        cx.notify();
        let choice =
            CsvChoice { charset: Some(csv.style.charset), separator: Some(csv.style.separator) };
        let task = cx
            .background_executor()
            .spawn(async move { FileDocument::open(&path, choice, &watch) });
        self.poll_progress(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.file_job = None;
                match result {
                    // 読んでいる間に編集されたものは、置き換えない。
                    Ok(_)
                        if root.workspace.is_editing()
                            || root.workspace.is_doc_dirty_by_id(csv.doc_id) =>
                    {
                        root.workspace
                            .set_error("読み直す間に変更されたので、開き直しませんでした");
                    }
                    Ok(file) => {
                        let notes = file.notes.join("\n");
                        root.workspace.replace_book(csv.doc_id, file);
                        root.keeper.close(csv.doc_id);
                        root.workspace.side_panel = None;
                        root.sync_inputs(window, cx);
                        if !notes.is_empty() {
                            root.workspace.set_info(notes);
                        }
                    }
                    Err(err) => {
                        log::failed("開く", &err);
                        root.workspace.set_error(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- 控えと復元 ----

    /// 控えを、一定の間隔で取り続ける。
    pub(crate) fn start_backups(&self, window: &mut Window, cx: &mut Context<Self>) {
        let keeper = self.keeper.clone();
        let task = cx.background_executor().spawn(async move { keeper.find() });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |root, cx| {
                root.found_backups = found;
                cx.notify();
            });
            loop {
                cx.background_executor().timer(backups::INTERVAL).await;
                let alive = this.update_in(cx, |root, window, cx| root.write_backups(window, cx));
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// 変わったブックの控えを、裏で順に取る。
    pub(crate) fn write_backups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backing_up || self.file_job.is_some() {
            return;
        }
        self.backing_up = true;
        let books: Vec<_> =
            self.workspace.docs.iter().map(|doc| (doc.id, doc.shared_file())).collect();
        cx.spawn_in(window, async move |this, cx| {
            for (doc_id, shared) in books {
                let ready = this.update(cx, |root, _| {
                    let watch = Arc::new(Watch::default());
                    // 順番を待つ間に閉じたブックの控えは、作らない。
                    root.workspace.doc_index_by_id(doc_id)?;
                    root.workspace.backup = root.keeper.may_yield(doc_id).then(|| watch.clone());
                    root.backup_watch = watch.clone();
                    Some((root.keeper.clone(), watch))
                });
                let Ok(ready) = ready else { return };
                let Some((keeper, watch)) = ready else { continue };
                let task = cx.background_executor().spawn(async move {
                    // 保存などで使っている間は、次の回に回す。
                    let Ok(file) = shared.try_lock() else { return Ok(false) };
                    keeper.write(doc_id, &file, &watch)
                });
                let done = task.await;
                let _ = this.update(cx, |root, cx| {
                    root.workspace.backup = None;
                    match done {
                        Ok(_) => root.backup_failed = false,
                        Err(Error::Cancelled) => {}
                        // 同じ知らせを、繰り返し出さない。
                        Err(error) if !root.backup_failed => {
                            root.backup_failed = true;
                            log::failed("控え", &error);
                            root.workspace.set_error(format!("控えを取れませんでした。{error}"));
                        }
                        Err(_) => {}
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |root, _| root.backing_up = false);
        })
        .detach();
    }

    /// 正しく終わるので、控えをすべて消す。
    fn end_backups(&self) {
        self.backup_watch.cancel();
        self.keeper.close_all();
    }

    /// 前の起動が残した控えを、すべて開く。
    pub(crate) fn restore_backups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_job.is_some() || self.workspace.commit_before_action().is_err() {
            self.workspace.set_info("読み書きが終わってから、もう一度選んでください");
            cx.notify();
            return;
        }
        let found = std::mem::take(&mut self.found_backups);
        let Some(first) = found.first() else { return };
        let job = FileJob::new(JobKind::Open, first.path.clone().unwrap_or_default());
        let watch = job.watch.clone();
        self.file_job = Some(job);
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            found.into_iter().map(|found| found.open(&watch)).collect::<Vec<_>>()
        });
        self.poll_progress(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let opened = task.await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.file_job = None;
                for result in opened {
                    match result {
                        Ok((file, slot)) => match root.workspace.restore_book(file) {
                            Ok((index, closed)) => {
                                if let Some(closed) = closed {
                                    root.keeper.close(closed);
                                }
                                let id = root.workspace.docs[index].id;
                                root.keeper.adopt(id, slot);
                            }
                            Err(err) => root.workspace.set_error(err.to_string()),
                        },
                        Err(err) => {
                            log::failed("復元", &err);
                            root.workspace.set_error(err.to_string());
                        }
                    }
                }
                root.sync_inputs(window, cx);
                window.focus(&root.grid_focus, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_save_doc(
        &mut self,
        doc_id: u64,
        save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_job.is_some() {
            self.close_plan = None;
            self.workspace.set_error("ほかの読み書きが終わるまでお待ちください");
            cx.notify();
            return;
        }
        if !self.commit_note(cx) {
            self.close_plan = None;
            return;
        }
        if self.workspace.is_editing() && self.workspace.commit_edit().is_err() {
            self.close_plan = None;
            cx.notify();
            return;
        }
        let Some(doc_index) = self.workspace.doc_index_by_id(doc_id) else {
            self.close_plan = None;
            return;
        };
        let current_path = self.workspace.docs[doc_index].path.clone();
        if !save_as && let Some(path) = current_path {
            self.save_to_path(doc_id, path, SaveConsent::default(), window, cx);
            return;
        }
        let title = self.workspace.docs[doc_index].title.clone();
        let dir = files::default_save_dir(current_path.as_deref());
        let suggested = files::suggested_save_name(current_path.as_deref(), &title);
        let receiver = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            let picked = receiver.await.ok().and_then(Result::ok).flatten();
            let _ = this.update_in(cx, |root, window, cx| match picked {
                Some(path) => match files::with_default_extension(path) {
                    Ok(path) => {
                        root.save_to_path(doc_id, path, SaveConsent::default(), window, cx);
                    }
                    Err(err) => {
                        root.close_plan = None;
                        root.workspace.set_error(err.to_string());
                        cx.notify();
                    }
                },
                // 保存先選択をキャンセルしたら、閉じる処理も中止する。
                None => {
                    root.close_plan = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 確認画面で「このまま保存」「上書き」を選んだ。
    pub(crate) fn accept_save(
        &mut self,
        save: PendingSave,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_save = None;
        let mut consent = save.consent;
        match save.question {
            SaveQuestion::Losses(losses) => consent.losses = losses,
            SaveQuestion::ChangedOutside | SaveQuestion::CannotMerge { .. } => {
                consent.overwrite = true;
            }
            SaveQuestion::Conflicts(conflicts) => self.picked(conflicts, &mut consent),
            SaveQuestion::History => consent.history = Some(true),
        }
        self.save_to_path(save.doc_id, save.path, consent, window, cx);
    }

    /// 確認画面で保存をやめた。閉じる途中なら、閉じるのもやめる。
    pub(crate) fn cancel_save(&mut self, cx: &mut Context<Self>) {
        self.confirm_save = None;
        self.close_plan = None;
        cx.notify();
    }

    pub(crate) fn save_to_path(
        &mut self,
        doc_id: u64,
        path: PathBuf,
        consent: SaveConsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc_index) = self.workspace.doc_index_by_id(doc_id) else {
            self.close_plan = None;
            return;
        };
        // 保存先を選ぶ間に、ほかの読み書きや入力が始まっていることがある。
        if self.file_job.is_some() || self.workspace.commit_before_action().is_err() {
            self.close_plan = None;
            self.workspace.set_error("保存できませんでした。もう一度保存してください");
            cx.notify();
            return;
        }
        if self.workspace.doc_index_by_path(&path).is_some_and(|other| other != doc_index) {
            self.close_plan = None;
            self.workspace.set_error(
                "そのファイルは、別のブックとして開いています。ほかの名前で保存してください",
            );
            cx.notify();
            return;
        }
        // 打ってすぐ保存しても、中身に合わせた高さで書く。
        fit_rows(&mut self.workspace.docs[doc_index], window);
        let doc = &self.workspace.docs[doc_index];
        let shared = doc.shared_file();
        let sheet = doc.active_sheet;
        let given = consent.clone();
        let names: Vec<String> =
            doc.read_book(|b| b.sheet_names().map(str::to_owned).collect()).unwrap_or_default();
        let job = FileJob::new(JobKind::Save, path.clone());
        let watch = job.watch.clone();
        self.file_job = Some(job);
        self.workspace.clear_notice();
        cx.notify();

        let save_path = path.clone();
        let keeping = self.keeping();
        let run = move || {
            let mut taken = Taken::default();
            let saved = match shared.lock() {
                Ok(mut file) => {
                    let to = &save_path;
                    history::save(&mut file, to, sheet, &consent, &keeping, &watch, &mut taken)
                }
                Err(_) => Err(Error::Damaged("ブックの状態が壊れています".to_owned())),
            };
            Ok((saved, taken))
        };
        let task = cx.background_executor().spawn(async move { history::with_room(run) });
        self.poll_progress(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let (result, taken) = task.await.unwrap_or_else(|error| (Err(error), Taken::default()));
            let _ = this.update_in(cx, |root, window, cx| {
                root.file_job = None;
                // 保存できなくても、取り込んだ変更はブックに入っている。
                let dropped = root.follow_merge(doc_id, &names, &taken);
                if taken.any && !root.workspace.is_editing() {
                    root.sync_inputs(window, cx);
                }
                let (result, trouble) = match result {
                    Ok(saved) => (Ok(saved.outcome), saved.trouble),
                    Err(error) => (Err(error), None),
                };
                match result {
                    Ok(SaveOutcome::Ask(question)) => {
                        let _ = root.flush_pending_inputs(window, cx);
                        root.sharing.start_picking(&question);
                        root.confirm_save =
                            Some(PendingSave { doc_id, path, question, consent: given });
                    }
                    Ok(SaveOutcome::Saved(saved_revision)) => {
                        root.sharing.saved(doc_id);
                        if let Some(pos) = root.workspace.doc_index_by_id(doc_id) {
                            root.workspace.docs[pos].mark_saved_revision(
                                saved_revision,
                                Some(path),
                                1,
                            );
                        }
                        root.history.stale = true;
                        root.macros.stale = true;
                        // 保存中に打たれて保留していた入力を反映する（反映されれば再び変更あり）。
                        let flush = root.flush_pending_inputs(window, cx);
                        if flush.is_err() {
                            root.close_plan = None;
                        } else if let Some(plan) = &mut root.close_plan {
                            plan.on_saved(doc_id);
                            root.advance_close_plan(window, cx);
                        } else {
                            root.workspace.set_info(Root::saved_notice(&taken));
                        }
                        if let Some(error) = trouble {
                            log::failed("変更履歴", &error);
                            root.workspace.set_error(format!(
                                "保存しましたが、変更履歴を残せませんでした。{error}"
                            ));
                        }
                        // 保存した内容の控えは、もう要らない。
                        root.write_backups(window, cx);
                    }
                    Err(err) => {
                        log::failed("保存", &err);
                        // 1冊でも失敗したら閉じない。
                        root.close_plan = None;
                        let _ = root.flush_pending_inputs(window, cx);
                        if err.is_busy() {
                            // 変更はそのまま持ち、空くのを待つ。
                            root.wait_to_save(doc_id, path, window, cx);
                        } else {
                            root.workspace.set_error(err.to_string());
                        }
                    }
                }
                if dropped > 0 {
                    root.workspace.set_error(
                        "保存中に入力したセルを、ほかの人が消していたため、入力できませんでした",
                    );
                }
                root.look_around(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn poll_progress(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(80)).await;
                let keep = this
                    .update(cx, |root, cx| {
                        let busy = root.file_job.is_some() || root.paste_control.is_some();
                        if busy {
                            cx.notify();
                        }
                        busy
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    // ---- コピー・貼り付け ----

    pub(crate) fn do_copy(&mut self, is_cut: bool, cx: &mut Context<Self>) {
        if let Some(tsv) = self.workspace.copy(is_cut) {
            cx.write_to_clipboard(ClipboardItem::new_string(tsv));
            cx.notify();
        }
    }

    pub(crate) fn do_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.paste_control.is_some() {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else { return };
        // 表の貼り付けでは、文字と絵の両方が入っていることがある。文字があれば、値として貼る。
        // ファイルだけのときの `text` は、ファイルの場所になる。
        let has_text = item.entries().iter().any(|e| matches!(e, gpui::ClipboardEntry::String(_)));
        let Some(text) = item.text().filter(|text| has_text && !text.is_empty()) else {
            self.paste_picture(&item, window, cx);
            return;
        };
        let is_internal = self.workspace.clipboard.as_ref().is_some_and(|c| c.tsv == text);
        let approx_cells = text.bytes().filter(|&b| b == b'\t' || b == b'\n').count();
        if is_internal || approx_cells < LARGE_PASTE_CELLS {
            if let Err(err) = self.workspace.paste_text(&text) {
                self.workspace.set_error(err.to_string());
            } else {
                self.grid.ensure_active_visible(&mut self.workspace);
                self.sync_inputs(window, cx);
            }
            cx.notify();
            return;
        }

        if let Err(err) = self.workspace.commit_before_action() {
            self.workspace.set_error(err.to_string());
            cx.notify();
            return;
        }
        self.workspace.ensure_hidden_rows_sync();
        let hidden = self.workspace.hidden_index().arc();
        let doc = self.workspace.doc();
        let doc_id = doc.id;
        let sheet = doc.active_sheet;
        let anchor = doc.sheet_view().selection.area().first;
        let cols = text.lines().next().map_or(1, |l| l.split('\t').count() as u32).max(1);
        let kinds = doc
            .read_book(|b| snapshot_column_kinds(b, sheet, anchor.column, cols))
            .unwrap_or_default();
        let control = Arc::new(PasteControl::default());
        let builder =
            match PasteBuilder::with_hidden(&text, anchor, kinds, control.clone(), &hidden) {
                Ok(b) => b,
                Err(err) => {
                    self.workspace.set_error(err.to_string());
                    cx.notify();
                    return;
                }
            };
        self.paste_control = Some(control);
        cx.notify();
        let task = cx.background_executor().spawn(async move { builder.finish_all() });
        self.poll_progress(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |root, window, cx| {
                root.paste_control = None;
                match result {
                    Ok((writes, area)) if root.workspace.doc().id == doc_id => {
                        if let Err(err) =
                            root.workspace.apply_cells_batch(sheet, "貼り付け", writes, area)
                        {
                            root.workspace.set_error(err.to_string());
                        } else {
                            root.grid.ensure_active_visible(&mut root.workspace);
                            // 待つ間に別のセルへ打ち始めていたら、入力欄に触れない。
                            if !root.workspace.is_editing() {
                                root.sync_inputs(window, cx);
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(msg) => root.workspace.set_info(msg),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- フィルターの隠れた行キャッシュ（版が同じ間は使い回し、大きい表は裏で計算） ----

    pub(crate) fn refresh_hidden_rows_if_needed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace.hidden_rows_needs_update() {
            return;
        }
        let doc = self.workspace.doc();
        let sheet = doc.active_sheet;
        let info = doc.read_book(|b| {
            let has_cond = b.filter(sheet).is_some_and(|f| f.has_conditions());
            let (used_rows, _) = b.size(sheet);
            (has_cond, used_rows)
        });
        let Some((has_cond, used_rows)) = info else {
            return;
        };
        if !has_cond || used_rows <= SYNC_FILTER_ROWS {
            self.workspace.ensure_hidden_rows_sync();
            return;
        }

        let shared = doc.shared_file();
        let key = self.workspace.begin_async_hidden_rows();
        let task = cx.background_executor().spawn(async move {
            let guard = shared.lock().ok()?;
            Some(guard.book.hidden_rows(key.sheet))
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Some(hidden) = task.await {
                let _ = this.update(cx, |root, cx| {
                    if root.workspace.apply_async_hidden_rows(key, hidden)
                        || !root.workspace.pending_commits.is_empty()
                    {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    // ---- 集計キャッシュの更新（版・選択が変わったときだけ実行） ----

    pub(crate) fn refresh_summary_if_needed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace.summary_needs_update() {
            return;
        }
        if let Some(prev) = self.summary_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        let doc = self.workspace.doc();
        let sheet = doc.active_sheet;
        let area = doc.sheet_view().selection.area();
        let rect_cells = doc.read_book(|b| summary_rect_cells(b, sheet, area));
        if let Some(cells) = rect_cells
            && cells <= SYNC_SUMMARY_CELLS
        {
            self.workspace.refresh_summary_sync();
            return;
        }

        // 大きい範囲（または保存中）は前の集計値を消して裏で全件計算する。
        let shared = doc.shared_file();
        let hidden = self.workspace.hidden_index().arc();
        let key = self.workspace.begin_async_summary();
        let cancel = Arc::new(AtomicBool::new(false));
        self.summary_cancel = Some(cancel.clone());
        let task = cx.background_executor().spawn(async move {
            let guard = shared.lock().ok()?;
            selection_summary_cancelable_visible(&guard.book, key.sheet, key.area, &hidden, &cancel)
        });
        cx.spawn_in(window, async move |this, cx| {
            // 取りやめた計算でも、保留した入力があれば描き直して反映する。
            let summary = task.await;
            let _ = this.update(cx, |root, cx| {
                let applied =
                    summary.is_some_and(|summary| root.workspace.apply_async_summary(key, summary));
                if applied || !root.workspace.pending_commits.is_empty() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
