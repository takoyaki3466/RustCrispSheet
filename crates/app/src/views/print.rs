//! 印刷の画面（Q1）。左に紙の見本、右に設定を置く。見本と印刷は、同じ命令を描く。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{TrySendError, sync_channel};
use std::time::Duration;

use gpui::{AnyElement, Context, FontWeight, Role, Window, canvas, div, prelude::*, px};
use rust_crisp_sheet_core::Area;
use rust_crisp_sheet_core::print::{Margins, PAGE_NUMBERS, PAPERS, PrintSetup, Scale};

use rust_crisp_sheet_io::Error;

use crate::files;
use crate::log;
use crate::pen::{Drawing, replay};
use crate::printer::{self, Order, PDF_PRINTER, Printers, Sheet};
use crate::printing::{Facts, Painter, Paper, What, plan};
use crate::theme::alpha;
use crate::views::history::quiet;
use crate::views::panels::chip;
use crate::views::{Root, centered};
use crate::widgets::{
    button, choices, glyph, icon_button, input_box, link, progress_bar, segment, segments, switch,
};

/// 設定の列の幅。
const SIDE: f32 = 292.;
/// プリンターに渡す前に、作っておく紙の数。
const AHEAD: usize = 8;

/// 印刷する先。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Pdf,
    Printer(String),
}

/// 進んでいる印刷。
struct Job {
    cancel: Arc<AtomicBool>,
    made: Arc<AtomicUsize>,
    total: usize,
}

pub(crate) struct PrintView {
    doc: u64,
    sheet: usize,
    selection: Area,
    what: What,
    setup: Arc<PrintSetup>,
    /// ページ番号を消す前の、紙の上下の文字。
    edges: Option<(String, String)>,
    papers: Vec<Paper>,
    painter: Painter,
    page: usize,
    /// 見せている紙。設定を変えたら作り直す。
    drawing: Option<Drawing>,
    /// 調べ終わるまでは `None`。
    printers: Option<Result<Printers, String>>,
    target: Option<Target>,
    copies: u32,
    job: Option<Job>,
    trouble: Option<String>,
}

#[cfg(test)]
impl PrintView {
    pub fn pages(&self) -> usize {
        self.papers.len()
    }

    pub fn marks(&self) -> usize {
        self.drawing.as_ref().map_or(0, |drawing| drawing.len())
    }

    pub fn is_ready(&self) -> bool {
        self.printers.is_some()
    }

    pub fn is_printing(&self) -> bool {
        self.job.is_some()
    }

    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }
}

impl Drop for PrintView {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Root {
    pub(crate) fn open_print(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.print.is_some() || !self.leave_edit(window, cx) {
            return;
        }
        if self.file_job.is_some() {
            self.workspace.set_error("開くか保存が終わってから、印刷してください".to_owned());
            cx.notify();
            return;
        }
        self.workspace.wait_for_background();
        let doc = self.workspace.doc();
        let (id, sheet, title) = (doc.id, doc.active_sheet, doc.title.clone());
        let Some(setup) = doc.read_book(|book| book.print(sheet).clone()) else {
            self.workspace.set_error("保存が終わってから、印刷してください".to_owned());
            cx.notify();
            return;
        };
        let (date, time) = crate::system::now();
        let selection = self.workspace.selection_area();
        self.print = Some(PrintView {
            doc: id,
            sheet,
            selection,
            what: What::Sheet,
            setup: Arc::new(setup),
            edges: None,
            papers: Vec::new(),
            painter: Painter::new(Facts { file: title, date, time }),
            page: 0,
            drawing: None,
            printers: None,
            target: None,
            copies: 1,
            job: None,
            trouble: None,
        });
        self.show_print_scale(window, cx);
        self.plan_print(cx);
        // プリンターを調べるのは、この画面を開いたときだけ（P10）。
        let task = cx.background_executor().spawn(async { printer::printers() });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |root, cx| {
                let Some(view) = root.print.as_mut().filter(|view| view.doc == id) else { return };
                if let Err(error) = &found {
                    log::failed("プリンター", &Error::Unwritable(error.clone()));
                }
                view.target = found.as_ref().ok().and_then(|found| match &found.usual {
                    Some(name) => Some(Target::Printer(name.clone())),
                    None if found.pdf => Some(Target::Pdf),
                    None => found.names.first().cloned().map(Target::Printer),
                });
                view.printers = Some(found);
                cx.notify();
            });
        })
        .detach();
    }

    /// 設定に合わせて、紙に割り付け直す。
    fn plan_print(&mut self, cx: &mut Context<Self>) {
        self.workspace.wait_for_background();
        let Some(view) = &mut self.print else { return };
        let papers = self
            .workspace
            .doc()
            .read_book(|book| plan(book, view.what, view.sheet, view.selection, &view.setup));
        if let Some(papers) = papers {
            view.page = view.page.min(papers.len().saturating_sub(1));
            view.papers = papers;
        }
        view.drawing = None;
        cx.notify();
    }

    fn change_print(&mut self, change: impl FnOnce(&mut PrintSetup), cx: &mut Context<Self>) {
        if let Some(view) = &mut self.print
            && view.job.is_none()
        {
            change(Arc::make_mut(&mut view.setup));
            self.plan_print(cx);
        }
    }

    fn turn_page(&mut self, page: usize, cx: &mut Context<Self>) {
        if let Some(view) = &mut self.print
            && page < view.papers.len()
            && page != view.page
        {
            view.page = page;
            view.drawing = None;
            cx.notify();
        }
    }

    /// 印刷の画面で押したキー。使ったら `true`。
    pub(crate) fn print_key(&mut self, key: &str, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = &self.print else { return false };
        if gpui::Focusable::focus_handle(&self.print_input, cx).is_focused(window) {
            return false;
        }
        let (page, last) = (view.page, view.papers.len().saturating_sub(1));
        let next = match key {
            "pagedown" | "right" | "down" => page + 1,
            "pageup" | "left" | "up" => page.saturating_sub(1),
            "home" => 0,
            "end" => last,
            _ => return false,
        };
        self.turn_page(next, cx);
        true
    }

    /// 倍率の欄に、いまの数字を入れる。
    fn show_print_scale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.print else { return };
        let percent = match view.setup.scale {
            Scale::Percent(percent) => percent,
            Scale::Fit { .. } => 100,
        };
        self.print_input.update(cx, |input, cx| {
            input.set_text_silent(&percent.to_string(), true, window, cx);
        });
    }

    /// 倍率の欄に打った数字を使う。
    pub(crate) fn print_scale_typed(&mut self, cx: &mut Context<Self>) {
        let text = self.print_input.read(cx).text().to_owned();
        // 全角の数字も受け取る。
        let digit = |c: char| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            _ => c,
        };
        let typed: String = text.chars().map(digit).collect();
        if let Ok(percent) = typed.trim().trim_end_matches('%').parse::<u32>()
            && (10..=400).contains(&percent)
        {
            self.change_print(|setup| setup.scale = Scale::Percent(percent), cx);
        }
    }

    /// 見せている紙を描いておく。
    pub(crate) fn settle_print(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // ほかのブックに替わったら、この画面は使えない。
        if self.print.as_ref().is_some_and(|view| view.doc != self.workspace.doc().id) {
            self.print = None;
        }
        let Some(view) = &mut self.print else { return };
        if view.drawing.is_some() || view.job.is_some() {
            return;
        }
        let (papers, page, painter) = (&view.papers, view.page, &mut view.painter);
        let marks =
            self.workspace.doc().read_book(|book| painter.draw(book, papers, page, window, cx));
        match marks {
            Some(marks) => view.drawing = Some(Arc::new(marks)),
            // 控えを取っている間は読めない。次に描くときにもう一度試す。
            None => {
                let entity = cx.entity().downgrade();
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(Duration::from_millis(40)).await;
                    let _ = entity.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
    }

    /// 閉じる。変えた設定は、シートに残す。進んでいる印刷は止める。
    pub(crate) fn close_print(&mut self, cx: &mut Context<Self>) {
        self.keep_print_setup();
        self.print = None;
        cx.notify();
    }

    pub(crate) fn keep_print_setup(&mut self) {
        let Some(view) = &self.print else { return };
        let (sheet, setup) = (view.sheet, view.setup.clone());
        if self.workspace.doc().id != view.doc {
            return;
        }
        self.workspace.wait_for_background();
        if self.workspace.doc().read_book(|book| *book.print(sheet) == *setup) == Some(true) {
            return;
        }
        let kept = self.workspace.change_book(|book| book.set_print(sheet, (*setup).clone()));
        if let Err(error) = kept {
            self.workspace.set_error(format!("印刷の設定を残せません。{error}"));
        }
    }

    fn start_print(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.print else { return };
        if view.job.is_some() || view.papers.is_empty() {
            return;
        }
        match view.target.clone() {
            Some(Target::Printer(name)) => self.run_print(name, None, window, cx),
            Some(Target::Pdf) => {
                let current = self.workspace.doc().path.clone();
                let dir = files::default_save_dir(current.as_deref());
                let title = self.workspace.doc().title.clone();
                let stem = std::path::Path::new(&title)
                    .file_stem()
                    .map_or(title.clone(), |stem| stem.to_string_lossy().into_owned());
                let receiver = cx.prompt_for_new_path(&dir, Some(&format!("{stem}.pdf")));
                cx.spawn_in(window, async move |this, cx| {
                    let picked = receiver.await.ok().and_then(Result::ok).flatten();
                    let Some(mut path) = picked else { return };
                    let is_pdf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
                    let mut taken = false;
                    if !is_pdf {
                        // 名前を足した先に、確かめていないファイルがあることがある。
                        let mut name = path.file_name().unwrap_or_default().to_owned();
                        name.push(".pdf");
                        path.set_file_name(name);
                        taken = path.exists();
                    }
                    let _ = this.update_in(cx, |root, window, cx| {
                        if taken {
                            if let Some(view) = &mut root.print {
                                view.trouble = Some(
                                    "同じ名前の .pdf があります。ほかの名前にしてください".into(),
                                );
                            }
                            cx.notify();
                        } else {
                            root.run_print(PDF_PRINTER.to_owned(), Some(path), window, cx);
                        }
                    });
                })
                .detach();
            }
            None => {}
        }
    }

    /// 紙を1枚ずつ描き、裏の印刷に渡す。
    pub(crate) fn run_print(
        &mut self,
        printer: String,
        output: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keep_print_setup();
        let title = self.workspace.doc().title.clone();
        let Some(view) = &mut self.print else { return };
        let (cancel, made) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let total = view.papers.len();
        view.job = Some(Job { cancel: cancel.clone(), made: made.clone(), total });
        view.trouble = None;
        let copies = if output.is_some() { 1 } else { view.copies };
        let order = Order { printer, output, title, copies };
        let (send, receive) = sync_channel::<Sheet>(AHEAD);
        let stop = cancel.clone();
        let task = cx.background_executor().spawn(async move {
            let done = printer::print(&order, &receive, &stop);
            // 失敗したら、紙を作るのも止める。
            stop.store(true, Ordering::Relaxed);
            done
        });
        cx.spawn_in(window, async move |this, cx| {
            let mut next = 0;
            let mut waiting: Option<Sheet> = None;
            while next < total && !cancel.load(Ordering::Relaxed) {
                if waiting.is_none() {
                    let drawn = this.update_in(cx, |root, window, cx| {
                        let doc = root.workspace.doc().id;
                        let view = root.print.as_mut().filter(|view| view.doc == doc)?;
                        let (papers, painter) = (&view.papers, &mut view.painter);
                        let setup = papers.get(next)?.setup.clone();
                        let marks = root
                            .workspace
                            .doc()
                            .read_book(|book| painter.draw(book, papers, next, window, cx))?;
                        Some(Sheet {
                            drawing: Arc::new(marks),
                            paper: setup.known_paper(),
                            landscape: setup.landscape,
                        })
                    });
                    match drawn {
                        Ok(drawn) => waiting = drawn,
                        Err(_) => break,
                    }
                }
                let sent = match waiting.take().map(|sheet| send.try_send(sheet)) {
                    Some(Ok(())) => true,
                    Some(Err(TrySendError::Full(sheet))) => {
                        waiting = Some(sheet);
                        false
                    }
                    Some(Err(TrySendError::Disconnected(_))) => break,
                    None => false,
                };
                if sent {
                    next += 1;
                    made.store(next, Ordering::Relaxed);
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
                // 画面の操作に、順番を譲る。
                let rest = Duration::from_millis(if sent { 1 } else { 15 });
                cx.background_executor().timer(rest).await;
            }
            if next < total {
                cancel.store(true, Ordering::Relaxed);
            }
            drop(send);
            let done = task.await;
            let _ = this.update(cx, |root, cx| {
                // 閉じてから開き直した画面は、ほかの印刷のもの。
                let mine = |job: &Job| Arc::ptr_eq(&job.made, &made);
                let view = root.print.as_mut();
                let Some(view) = view.filter(|view| view.job.as_ref().is_some_and(mine)) else {
                    return;
                };
                view.job = None;
                match done {
                    Ok(_) => {
                        let pdf = view.target == Some(Target::Pdf);
                        root.print = None;
                        root.workspace.set_info(if pdf {
                            "PDF を保存しました"
                        } else {
                            "プリンターに送りました"
                        });
                    }
                    Err(error) if error == printer::CANCELLED => {}
                    Err(error) => {
                        log::failed("印刷", &Error::Unwritable(error.clone()));
                        view.trouble = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ---- 描画 ----

    pub(crate) fn print_dialog(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.print.as_ref()?;
        let theme = self.theme;
        let room = window.viewport_size();
        let width = (room.width.as_f32() - 48.).min(1080.);
        let height = (room.height.as_f32() - 48.).min(860.);
        let card = div()
            .id("print-card")
            .role(Role::Dialog)
            .aria_label("印刷")
            .w(px(width))
            .h(px(height))
            .rounded(px(20.))
            .overflow_hidden()
            .bg(theme.card)
            .shadow_lg()
            .occlude()
            .flex()
            .child(self.print_preview(view, (width - SIDE, height), cx))
            .child(self.print_settings(view, cx));
        Some(centered("print", card))
    }

    /// 紙の見本。
    fn print_preview(
        &self,
        view: &PrintView,
        (width, height): (f32, f32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const GAP: f32 = 24.;
        const TURN: f32 = 44.;
        let theme = self.theme;
        let place = div()
            .w(px(width))
            .h_full()
            .bg(theme.ink(0.06))
            .flex()
            .flex_col()
            .items_center()
            .justify_center();
        let Some(paper) = view.papers.get(view.page) else {
            let text = "印刷する内容がありません";
            return place.text_color(theme.sub).child(text).into_any_element();
        };
        let (wide, tall) = paper.setup.page_size();
        let scale = ((width - GAP * 2.) / wide).min((height - GAP - TURN) / tall).max(0.05);
        let drawing = view.drawing.clone();
        let sheet = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let Some(drawing) = &drawing else { return };
                replay(drawing, bounds.origin, scale, window, cx);
            },
        )
        .size_full();
        let (page, count) = (view.page, view.papers.len());
        let turn = |id, glyph, label, to: Option<usize>| {
            icon_button(id, glyph, label, false, &theme)
                .when(to.is_none(), |d| d.opacity(0.3).cursor_default())
                .when_some(to, |d, to| {
                    d.on_click(cx.listener(move |this, _, _, cx| this.turn_page(to, cx)))
                })
        };
        place
            .child(
                div()
                    .flex_none()
                    .w(px(wide * scale))
                    .h(px(tall * scale))
                    .bg(gpui::white())
                    .shadow_md()
                    .overflow_hidden()
                    .child(sheet),
            )
            .child(
                div()
                    .h(px(TURN))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(turn("page-before", glyph::LEFT, "前のページ", page.checked_sub(1)))
                    .child(
                        div()
                            .min_w(px(72.))
                            .text_center()
                            .text_size(px(12.5))
                            .child(format!("{} / {count}", page + 1)),
                    )
                    .child(turn(
                        "page-next",
                        glyph::RIGHT,
                        "次のページ",
                        (page + 1 < count).then_some(page + 1),
                    )),
            )
            .into_any_element()
    }

    fn print_settings(&self, view: &PrintView, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let setup = &view.setup;
        let titled = |title: &'static str| {
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(div().text_size(px(12.)).text_color(theme.sub).child(title))
        };

        let whats = [What::Sheet, What::Selection, What::Book];
        let names = ["シート", "選んだ範囲", "ブック全体"];
        let range = titled("範囲")
            .child(segments(
                "print-what",
                &theme,
                whats.iter().position(|what| *what == view.what),
                whats.into_iter().zip(names).enumerate().map(|(index, (what, name))| {
                    segment(("print-what", index), name, view.what == what, &theme).on_click(
                        cx.listener(move |this, _, _, cx| {
                            if let Some(view) = &mut this.print
                                && view.job.is_none()
                            {
                                view.what = what;
                                view.page = 0;
                                this.plan_print(cx);
                            }
                        }),
                    )
                }),
            ))
            .children(match view.what {
                What::Selection => {
                    let area = view.selection;
                    let kept = setup.areas == [area];
                    (!kept).then(|| {
                        link("print-area-keep", "いつもこの範囲を印刷する", &theme).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(view) = &mut this.print {
                                    view.what = What::Sheet;
                                }
                                this.change_print(|setup| setup.areas = vec![area], cx);
                            }),
                        )
                    })
                }
                What::Sheet if !setup.areas.is_empty() => {
                    Some(link("print-area-clear", "印刷範囲を解除", &theme).on_click(cx.listener(
                        |this, _, _, cx| this.change_print(|setup| setup.areas.clear(), cx),
                    )))
                }
                _ => None,
            });

        let papers = PAPERS.iter().enumerate().map(|(index, paper)| {
            chip(("print-paper", index), paper.name, setup.paper == paper.code, &theme).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.change_print(|setup| setup.paper = paper.code, cx);
                }),
            )
        });
        let ways = [("縦", false), ("横", true)].into_iter().enumerate();
        let paper = titled("紙").child(choices(4).children(papers)).child(segments(
            "print-way",
            &theme,
            Some(usize::from(setup.landscape)),
            ways.map(|(index, (name, landscape))| {
                segment(("print-way", index), name, setup.landscape == landscape, &theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.change_print(|setup| setup.landscape = landscape, cx);
                    }),
                )
            }),
        ));

        let margins =
            [("標準", Margins::NORMAL), ("狭い", Margins::NARROW), ("広い", Margins::WIDE)];
        let margin = titled("余白").child(segments(
            "print-margin",
            &theme,
            margins.iter().position(|(_, margins)| *margins == setup.margins),
            margins.into_iter().enumerate().map(|(index, (name, margins))| {
                segment(("print-margin", index), name, setup.margins == margins, &theme).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.change_print(|setup| setup.margins = margins, cx);
                    }),
                )
            }),
        ));

        let one_wide = Scale::Fit { wide: 1, tall: 0 };
        let one_page = Scale::Fit { wide: 1, tall: 1 };
        let own = matches!(setup.scale, Scale::Percent(_));
        let fits =
            [("数字で指定", None), ("横を1ページ", Some(one_wide)), ("1ページ", Some(one_page))];
        let is_on = |fit: Option<Scale>| fit.map_or(own, |fit| setup.scale == fit);
        let scale = titled("倍率")
            .child(segments(
                "print-scale",
                &theme,
                fits.iter().position(|(_, fit)| is_on(*fit)),
                fits.into_iter().enumerate().map(|(index, (name, fit))| {
                    segment(("print-scale", index), name, is_on(fit), &theme).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if fit.is_some() || !own {
                                let next = fit.unwrap_or(Scale::Percent(100));
                                this.change_print(|setup| setup.scale = next, cx);
                                this.show_print_scale(window, cx);
                            }
                        },
                    ))
                }),
            ))
            .when(own, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(input_box(&self.print_input, &theme, cx).flex_none().w(px(84.)))
                        .child(div().text_color(theme.sub).child("%（10〜400）")),
                )
            });

        let toggle = |id: &'static str, name: &'static str, on: bool| {
            let row = div().h(px(30.)).flex().items_center().gap(px(8.));
            (
                row.child(div().flex_1().min_w_0().truncate().child(name)),
                switch(id, name, on, &theme),
            )
        };
        // 繰り返す行は、固定している行。固定していなければ、範囲の1行目。
        let frozen = self.workspace.doc().read_book(|book| book.frozen(view.sheet).rows);
        let title = match frozen {
            Some(rows) if rows > 0 => (1, rows),
            _ => setup.areas.first().map_or((1, 1), |area| (area.first.row, area.first.row)),
        };
        let has_title = setup.title_rows.is_some();
        let (titles, titles_switch) = toggle("print-titles", "見出しの行を繰り返す", has_title);
        let (numbers, numbers_switch) =
            toggle("print-numbers", "ページ番号", setup.has_page_numbers());
        let (lines, lines_switch) = toggle("print-lines", "目盛り線", setup.gridlines);
        let (heads, heads_switch) = toggle("print-heads", "行と列の番号", setup.headings);
        let marks = titled("載せるもの")
            .gap(px(0.))
            .child(titles.child(titles_switch.on_click(cx.listener(move |this, _, _, cx| {
                this.change_print(
                    |setup| setup.title_rows = if has_title { None } else { Some(title) },
                    cx,
                );
            }))))
            .child(numbers.child(
                numbers_switch.on_click(cx.listener(|this, _, _, cx| this.toggle_page_numbers(cx))),
            ))
            .child(lines.child(lines_switch.on_click(cx.listener(|this, _, _, cx| {
                this.change_print(|setup| setup.gridlines = !setup.gridlines, cx);
            }))))
            .child(heads.child(heads_switch.on_click(cx.listener(|this, _, _, cx| {
                this.change_print(|setup| setup.headings = !setup.headings, cx);
            }))));

        div()
            .w(px(SIDE))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .pt(px(18.))
                    .px(px(20.))
                    .pb(px(8.))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("印刷"),
                    )
                    .child(
                        icon_button("print-close", glyph::CLOSE, "閉じる", false, &theme)
                            .on_click(cx.listener(|this, _, _, cx| this.close_print(cx))),
                    ),
            )
            .child(
                div()
                    .id("print-settings")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(20.))
                    .pb(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(self.print_targets(view, cx))
                    .child(range)
                    .child(paper)
                    .child(margin)
                    .child(scale)
                    .child(marks),
            )
            .child(self.print_footer(view, cx))
            .into_any_element()
    }

    fn toggle_page_numbers(&mut self, cx: &mut Context<Self>) {
        let Some(view) = &mut self.print else { return };
        let on = view.setup.has_page_numbers();
        let before = (view.setup.header.clone(), view.setup.footer.clone());
        let edges = if on { view.edges.replace(before) } else { view.edges.take() };
        self.change_print(
            |setup| {
                if on {
                    setup.remove_page_numbers();
                } else if let Some((header, footer)) = edges {
                    (setup.header, setup.footer) = (header, footer);
                } else if setup.footer.is_empty() {
                    setup.footer = PAGE_NUMBERS.to_owned();
                } else {
                    setup.footer.push_str(if setup.footer.contains("&C") {
                        " &P / &N"
                    } else {
                        PAGE_NUMBERS
                    });
                }
            },
            cx,
        );
    }

    /// 印刷する先と部数。
    fn print_targets(&self, view: &PrintView, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let place = div().flex_none().flex().flex_col();
        let found = match &view.printers {
            None => {
                return place
                    .child(quiet("プリンターを調べています", theme.sub))
                    .into_any_element();
            }
            Some(Err(error)) => {
                return place.child(quiet(error.clone(), theme.sub)).into_any_element();
            }
            Some(Ok(found)) => found,
        };
        let hover = theme.ink(0.05);
        let target = |index: usize, name: String, target: Target| {
            let on = view.target.as_ref() == Some(&target);
            div()
                .id(("print-target", index))
                .role(Role::RadioButton)
                .aria_label(name.clone())
                .aria_selected(on)
                .h(px(32.))
                .mx(px(-8.))
                .px(px(8.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(on, |d| d.bg(alpha(theme.accent, 0.16)).text_color(theme.accent_text))
                .when(!on, |d| d.hover(move |style| style.bg(hover)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(view) = &mut this.print
                        && view.job.is_none()
                    {
                        view.target = Some(target.clone());
                        view.trouble = None;
                        cx.notify();
                    }
                }))
                .child(div().min_w_0().truncate().child(name))
        };
        let pdf = if found.pdf {
            target(0, "PDF に保存".to_owned(), Target::Pdf).into_any_element()
        } else {
            quiet(
                "PDF を作るには、Windows の機能で「Microsoft Print to PDF」を有効にしてください",
                theme.sub,
            )
        };
        let names = found.names.iter().enumerate();
        let printers = names
            .map(|(index, name)| target(index + 1, name.clone(), Target::Printer(name.clone())));
        let to_paper = matches!(view.target, Some(Target::Printer(_)));
        let copies = view.copies;
        let step = |id, glyph, label, next: u32| {
            icon_button(id, glyph, label, false, &theme).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(view) = &mut this.print
                        && view.job.is_none()
                    {
                        view.copies = next.clamp(1, 99);
                        cx.notify();
                    }
                },
            ))
        };
        place
            .child(pdf)
            .children(printers)
            .when(to_paper, |d| {
                d.child(
                    div()
                        .h(px(34.))
                        .flex()
                        .items_center()
                        .child(div().flex_1().child("部数"))
                        .child(step("copies-less", glyph::DOWN, "減らす", copies - 1))
                        .child(div().w(px(28.)).text_center().child(copies.to_string()))
                        .child(step("copies-more", glyph::UP, "増やす", copies + 1)),
                )
            })
            .into_any_element()
    }

    fn print_footer(&self, view: &PrintView, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let place = div().flex_none().px(px(20.)).py(px(14.)).flex().flex_col().gap(px(8.));
        if let Some(job) = &view.job {
            let made = job.made.load(Ordering::Relaxed);
            let cancel = job.cancel.clone();
            return place
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(progress_bar(made as f32 / job.total.max(1) as f32, &theme))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.))
                                .text_color(theme.sub)
                                .child(format!("{made} / {}", job.total)),
                        )
                        .child(
                            button("print-stop", "中止", false, &theme)
                                .on_click(move |_, _, _| cancel.store(true, Ordering::Relaxed)),
                        ),
                )
                .into_any_element();
        }
        let label = if view.target == Some(Target::Pdf) { "PDF を保存" } else { "印刷" };
        let ready = view.target.is_some() && !view.papers.is_empty();
        place
            .children(
                view.trouble
                    .clone()
                    .map(|text| div().text_size(px(12.)).text_color(theme.danger).child(text)),
            )
            .child(
                button("print-run", label, true, &theme)
                    .w_full()
                    .when(!ready, |d| d.opacity(0.4).cursor_default())
                    .when(ready, |d| {
                        d.on_click(cx.listener(|this, _, window, cx| this.start_print(window, cx)))
                    }),
            )
            .into_any_element()
    }
}
