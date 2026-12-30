//! 「マクロ」の操作盤と、流れ図・説明・コードを並べる画面（N9）。読むだけで、実行も書き換えもしない。

use std::ops::RangeInclusive;
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Context, FontWeight, ListAlignment, ListState, PathBuilder, Pixels, Role,
    ScrollHandle, ScrollStrategy, UniformListScrollHandle, Window, canvas, div, list, point,
    prelude::*, px, uniform_list,
};
use rust_crisp_sheet_io::Error;
use rust_crisp_sheet_macros::{Chart, Module, ModuleKind, Node, NodeKind, Procedure, Project};

use crate::files;
use crate::grid::sections::Section;
use crate::log;
use crate::theme::{Theme, alpha};
use crate::views::Root;
use crate::views::history::quiet;
use crate::views::panels::chip;
use crate::views::rail::stack;
use crate::widgets::{button, choices, glyph, icon_button, link};

/// これより狭ければ、流れ図・説明・コードを1つずつ見せる。
const NARROW: f32 = 760.;
/// 説明とコードの列の幅の割合。
const SIDE_SHARE: f32 = 0.42;
/// 流れ図のうち、見えている所の外側に余分に作る幅。
const AROUND: f32 = 300.;
const CODE_ROW: f32 = 20.;

/// 狭い画面で見せているもの。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Flow,
    Story,
    Code,
}

/// 選んだ所。3つの見せ方で、同じ所を示す。
#[derive(Clone, Debug, PartialEq)]
struct Picked {
    /// 説明の番号。
    ids: RangeInclusive<usize>,
    lines: RangeInclusive<usize>,
    node: Option<usize>,
}

struct Page {
    /// モジュールと手続きの番号。
    at: (usize, usize),
    chart: Option<Arc<Chart>>,
    picked: Option<Picked>,
    tab: Tab,
    flow: ScrollHandle,
    story: ListState,
    code: UniformListScrollHandle,
}

impl Page {
    fn new(at: (usize, usize), procedure: &Procedure, tab: Tab) -> Self {
        let chart = procedure.chart().map(Arc::new);
        let code = UniformListScrollHandle::new();
        code.scroll_to_item(*procedure.lines.start(), ScrollStrategy::Top);
        Self {
            at,
            tab: if chart.is_some() { tab } else { Tab::Code },
            chart,
            picked: None,
            flow: ScrollHandle::new(),
            story: ListState::new(procedure.story.len(), ListAlignment::Top, px(400.)),
            code,
        }
    }
}

type Found = Result<Option<Arc<Project>>, String>;

#[derive(Default)]
pub(crate) struct MacroView {
    /// 読んだブックの番号。
    key: Option<u64>,
    loading: Option<u64>,
    /// 保存などで中身が変わったので、読み直す。
    pub stale: bool,
    found: Option<Found>,
    page: Option<Page>,
}

#[cfg(test)]
impl MacroView {
    pub fn procedures(&self) -> Option<usize> {
        let project = self.found.as_ref()?.as_ref().ok()?.as_ref()?;
        Some(project.modules.iter().map(|m| m.procedures.len()).sum())
    }

    pub fn trouble(&self) -> Option<&str> {
        self.found.as_ref()?.as_ref().err().map(String::as_str)
    }

    pub fn picked_lines(&self) -> Option<RangeInclusive<usize>> {
        self.page.as_ref()?.picked.as_ref().map(|picked| picked.lines.clone())
    }

    pub fn nodes(&self) -> Option<usize> {
        self.page.as_ref()?.chart.as_ref().map(|chart| chart.nodes.len())
    }
}

impl Root {
    /// 「マクロ」を開いている間、今のブックのマクロを裏で読む。
    pub(crate) fn settle_macros(&mut self, cx: &mut Context<Self>) {
        if self.settings.section != Some(Section::Macro) {
            return;
        }
        let doc = self.workspace.doc();
        let (id, shared) = (doc.id, doc.shared_file());
        let view = &mut self.macros;
        if view.loading == Some(id) || (view.key == Some(id) && !view.stale) {
            return;
        }
        if view.key != Some(id) {
            *view = MacroView::default();
        }
        view.stale = false;
        view.loading = Some(id);
        let task = cx.background_executor().spawn(async move {
            crate::history::with_room(move || {
                let bytes = shared
                    .lock()
                    .map_err(|_| Error::Damaged("ブックの状態が壊れています".to_owned()))?
                    .macros()?;
                Ok(bytes.map(|bytes| rust_crisp_sheet_macros::read(&bytes)))
            })
        });
        cx.spawn(async move |this, cx| {
            let found = match task.await {
                Ok(None) => Ok(None),
                Ok(Some(Ok(project))) => Ok(Some(Arc::new(project))),
                Ok(Some(Err(error))) => Err(error.to_string()),
                Err(error) => {
                    log::failed("マクロ", &error);
                    Err(error.to_string())
                }
            };
            let _ = this.update(cx, |root, cx| {
                let view = &mut root.macros;
                if view.loading != Some(id) {
                    return;
                }
                (view.loading, view.key) = (None, Some(id));
                // 中身が変わっていたら、同じ名前の手続きを開き直す。なければ画面を閉じる。
                let before = view.found.replace(found);
                if let Some(page) = view.page.take() {
                    let now = view.found.as_ref().and_then(|found| found.as_ref().ok()?.as_ref());
                    let old = before.as_ref().and_then(|found| found.as_ref().ok()?.as_ref());
                    view.page = old.zip(now).and_then(|(old, now)| follow(page, old, now));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn project(&self) -> Option<&Arc<Project>> {
        self.macros.found.as_ref()?.as_ref().ok()?.as_ref()
    }

    /// 流れ図の画面が、表の上に出ているか。
    pub(crate) fn is_macro_open(&self) -> bool {
        self.settings.section == Some(Section::Macro)
            && self.macros.page.is_some()
            && self.macros.key == Some(self.workspace.doc().id)
    }

    pub(crate) fn close_macro(&mut self, cx: &mut Context<Self>) {
        self.macros.page = None;
        cx.notify();
    }

    pub(crate) fn open_macro(
        &mut self,
        at: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_edit(window, cx) {
            return;
        }
        let Some((_, procedure)) = self.project().and_then(|project| pair(project, at)) else {
            return;
        };
        let tab = self.macros.page.as_ref().map(|page| page.tab).unwrap_or_default();
        self.macros.page = Some(Page::new(at, procedure, tab));
        cx.notify();
    }

    /// 流れ図の箱を選び、対応する説明とコードを見せる。
    pub(crate) fn pick_node(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(page) = &self.macros.page else { return };
        let Some(node) = page.chart.as_ref().and_then(|chart| chart.nodes.get(index)) else {
            return;
        };
        let picked = Picked { ids: node.ids.clone(), lines: node.lines.clone(), node: Some(index) };
        self.show_picked(picked, false, cx);
    }

    fn pick_story(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(page) = &self.macros.page else { return };
        let Some((_, procedure)) = self.project().and_then(|project| pair(project, page.at)) else {
            return;
        };
        let Some(story) = procedure.story.get(index) else { return };
        let nodes = page.chart.iter().flat_map(|chart| &chart.nodes);
        let node = nodes.enumerate().find(|(_, node)| node.ids.contains(&story.id));
        let node = node.map(|(at, _)| at);
        let picked = Picked { ids: story.id..=story.id, lines: story.lines.clone(), node };
        self.show_picked(picked, true, cx);
    }

    fn show_picked(&mut self, picked: Picked, from_story: bool, cx: &mut Context<Self>) {
        let Some(project) = self.project().cloned() else { return };
        let Some(page) = &mut self.macros.page else { return };
        let Some((_, procedure)) = pair(&project, page.at) else { return };
        page.code.scroll_to_item(*picked.lines.start(), ScrollStrategy::Center);
        if !from_story
            && let Some(at) = procedure.story.iter().position(|s| picked.ids.contains(&s.id))
        {
            page.story.scroll_to_reveal_item(at);
        }
        let node = picked.node.zip(page.chart.as_ref()).and_then(|(at, c)| c.nodes.get(at));
        if let Some(node) = node {
            reveal(&page.flow, node);
        }
        page.picked = Some(picked);
        cx.notify();
    }

    /// 流れ図を SVG に書き出す。
    fn export_macro(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = &self.macros.page else { return };
        let Some((_, procedure)) = self.project().and_then(|project| pair(project, page.at)) else {
            return;
        };
        let Some(chart) = page.chart.clone() else { return };
        let dir = files::default_save_dir(self.workspace.doc().path.as_deref());
        let receiver = cx.prompt_for_new_path(&dir, Some(&format!("{}.svg", procedure.name)));
        cx.spawn_in(window, async move |this, cx| {
            let Some(mut path) = receiver.await.ok().and_then(Result::ok).flatten() else { return };
            // 名前を足すと、確かめていないファイルを消すことがある。
            let added = path.extension().is_none();
            if added {
                path.set_extension("svg");
            }
            let write = move || {
                if added && path.exists() {
                    return Err(Error::Unwritable(
                        "同じ名前の .svg があります。ほかの名前で書き出してください".to_owned(),
                    ));
                }
                std::fs::write(&path, chart.to_svg()).map_err(Error::from)
            };
            let result = cx.background_executor().spawn(async move { write() }).await;
            let _ = this.update(cx, |root, cx| {
                match result {
                    Ok(()) => root.workspace.set_info("流れ図を書き出しました"),
                    Err(error) => {
                        log::failed("流れ図", &error);
                        root.workspace.set_error(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- 描画 ----

    pub(crate) fn macro_section(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let project = match &self.macros.found {
            _ if self.macros.key != Some(self.workspace.doc().id) => {
                return vec![quiet("読み込んでいます", theme.sub)];
            }
            None => return vec![quiet("読み込んでいます", theme.sub)],
            Some(Err(trouble)) => return vec![quiet(trouble.clone(), theme.sub)],
            Some(Ok(None)) => return vec![quiet("このブックに、マクロはありません", theme.sub)],
            Some(Ok(Some(project))) => project,
        };
        let filled = |(_, module): &(usize, &Module)| !module.procedures.is_empty();
        let modules: Vec<_> = project.modules.iter().enumerate().filter(filled).collect();
        if modules.is_empty() {
            return vec![quiet("手続きは、まだ書かれていません", theme.sub)];
        }
        let open = self.macros.page.as_ref().map(|page| page.at);
        let hover = theme.ink(0.05);
        modules
            .into_iter()
            .map(|(m, module)| {
                let rows = module.procedures.iter().enumerate().map(|(p, procedure)| {
                    let on = open == Some((m, p));
                    div()
                        .id(("macro", m * 100_000 + p))
                        .role(Role::Button)
                        .aria_label(procedure.name.clone())
                        .h(px(30.))
                        .mx(px(-6.))
                        .px(px(6.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(alpha(theme.accent, 0.16)))
                        .when(!on, |d| d.hover(move |s| s.bg(hover)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_macro((m, p), window, cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.5))
                                .child(procedure.name.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(theme.sub)
                                .child(procedure.kind),
                        )
                });
                stack("macro-module")
                    .gap(px(2.))
                    .py(px(6.))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(module.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.sub)
                                    .child(kind_name(module.kind)),
                            ),
                    )
                    .children(rows)
                    .into_any_element()
            })
            .collect()
    }

    /// 表の上に重ねる、流れ図・説明・コードの画面。`width` は使える幅。
    pub(crate) fn macro_page(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.is_macro_open() {
            return None;
        }
        let theme = self.theme;
        let page = self.macros.page.as_ref()?;
        let (module, procedure) = pair(self.project()?, page.at)?;
        let narrow = width < NARROW;
        let title = format!("{}  {}", module.name, procedure.name);
        let picked = page.picked.as_ref().and_then(|p| page.chart.as_ref()?.nodes.get(p.node?));
        let follow = picked.and_then(|node| self.follow_link(node, cx));
        let header = div()
            .flex_none()
            .h(px(44.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().flex_1())
            .children(follow)
            .when(page.chart.is_some(), |d| {
                d.child(
                    button("macro-svg", "SVG に書き出す", false, &theme)
                        .on_click(cx.listener(|this, _, window, cx| this.export_macro(window, cx))),
                )
            })
            .child(
                icon_button("macro-close", glyph::CLOSE, "表に戻る", false, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.close_macro(cx))),
            );
        let titled = |name: &'static str, body: AnyElement| {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .px(px(12.))
                        .py(px(6.))
                        .text_size(px(12.))
                        .text_color(theme.sub)
                        .child(name),
                )
                .child(div().flex_1().min_h_0().child(body))
        };
        let body = if narrow {
            let tabs = [("流れ図", Tab::Flow), ("説明", Tab::Story), ("コード", Tab::Code)];
            let tabs = tabs.into_iter().enumerate().map(|(i, (name, tab))| {
                chip(("macro-tab", i), name, page.tab == tab, &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(page) = &mut this.macros.page {
                            page.tab = tab;
                        }
                        cx.notify();
                    },
                ))
            });
            let tabs: Vec<_> = tabs.collect();
            let shown = match page.tab {
                Tab::Flow => self.flow_view(page, procedure, cx),
                Tab::Story => self.story_view(page, cx),
                Tab::Code => self.code_view(page, module, cx),
            };
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(div().px(px(12.)).pb(px(8.)).child(choices(3).children(tabs)))
                .child(div().flex_1().min_h_0().child(shown))
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(div().flex_1().min_w_0().h_full().child(self.flow_view(page, procedure, cx)))
                .child(
                    div()
                        .flex_none()
                        .w(px(width * SIDE_SHARE))
                        .h_full()
                        .border_l_1()
                        .border_color(theme.line)
                        .flex()
                        .flex_col()
                        .child(titled("説明", self.story_view(page, cx)))
                        .child(
                            titled("コード", self.code_view(page, module, cx))
                                .border_t_1()
                                .border_color(theme.line),
                        ),
                )
        };
        Some(
            div()
                .id("macro-page")
                .role(Role::Group)
                .aria_label("マクロの流れ図")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom(px(36.))
                .occlude()
                .rounded(px(14.))
                .bg(theme.card)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }

    /// 選んだ箱から、行き先や、呼び出している手続きへ移る。
    fn follow_link(&self, node: &Node, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        if let Some(target) = node.target {
            let go = link("macro-target", "行き先を見る", &theme)
                .text_size(px(12.5))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_node(target, cx)));
            return Some(go.into_any_element());
        }
        let name = node.calls.as_ref()?.to_lowercase();
        // 同じモジュールの手続きを、先に探す。
        let here = self.macros.page.as_ref()?.at.0;
        let project = self.project()?;
        let order = std::iter::once(here).chain((0..project.modules.len()).filter(|m| *m != here));
        let at = order.into_iter().find_map(|m| {
            let all = &project.modules.get(m)?.procedures;
            Some((m, all.iter().position(|p| p.name.to_lowercase() == name)?))
        })?;
        let label = format!("「{}」を開く", node.calls.as_ref()?);
        let go = link("macro-call", label, &theme)
            .text_size(px(12.5))
            .on_click(cx.listener(move |this, _, window, cx| this.open_macro(at, window, cx)));
        Some(go.into_any_element())
    }

    fn flow_view(&self, page: &Page, procedure: &Procedure, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let Some(chart) = page.chart.clone() else {
            let why = procedure.trouble.unwrap_or("流れ図にできません");
            return div().p(px(16.)).child(quiet(why, theme.sub)).into_any_element();
        };
        let picked = page.picked.as_ref().and_then(|picked| picked.node);
        // 前に描いたときの見えている所。まだなければ、頭の方を作る。
        let (seen, offset) = (page.flow.bounds(), page.flow.offset());
        let (seen_w, seen_h) = (seen.size.width.as_f32(), seen.size.height.as_f32());
        let (seen_w, seen_h) = if seen_h > 0. { (seen_w, seen_h) } else { (2000., 1400.) };
        let (x, y) = (-offset.x.as_f32(), -offset.y.as_f32());
        let near = |node: &Node| {
            node.y < y + seen_h + AROUND
                && node.y + node.height > y - AROUND
                && node.x < x + seen_w + AROUND
                && node.x + node.width > x - AROUND
        };
        let boxes = chart.nodes.iter().enumerate().filter(|(_, node)| near(node));
        let boxes: Vec<AnyElement> = boxes
            .map(|(index, node)| {
                div()
                    .id(("flow-node", index))
                    .role(Role::Button)
                    .aria_label(node.text.concat())
                    .absolute()
                    .left(px(node.x))
                    .top(px(node.y))
                    .w(px(node.width))
                    .h(px(node.height))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .children(
                        node.text.iter().map(|row| div().whitespace_nowrap().child(row.clone())),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_node(index, cx)))
                    .into_any_element()
            })
            .collect();
        let labels = chart.edges.iter().filter_map(|edge| edge.label);
        let labels: Vec<AnyElement> = labels
            .filter(|(_, _, at)| (y - AROUND..y + seen_h + AROUND).contains(at))
            .map(|(text, x, y)| {
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y - 14.))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(theme.sub)
                    .whitespace_nowrap()
                    .child(text)
                    .into_any_element()
            })
            .collect();
        let (width, height) = (chart.width, chart.height);
        let shapes = canvas(
            |_, _, _| (),
            move |bounds, (), window, _| paint_flow(&chart, picked, &theme, bounds, window),
        );
        div()
            .id("macro-flow")
            .size_full()
            .overflow_scroll()
            .track_scroll(&page.flow)
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(height))
                    .child(shapes.absolute().top_0().left_0().size_full())
                    .children(labels)
                    .children(boxes),
            )
            .into_any_element()
    }

    fn story_view(&self, page: &Page, cx: &mut Context<Self>) -> AnyElement {
        let row = cx.processor(|this, index: usize, _, cx| this.story_row(index, cx));
        list(page.story.clone(), row).size_full().into_any_element()
    }

    fn story_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let page = self.macros.page.as_ref();
        let story = page.and_then(|page| {
            let (_, procedure) = pair(self.project()?, page.at)?;
            Some((page, procedure.story.get(index)?))
        });
        let Some((page, story)) = story else { return div().into_any_element() };
        let on = page.picked.as_ref().is_some_and(|picked| picked.ids.contains(&story.id));
        let hover = theme.ink(0.05);
        div()
            .id(("story", index))
            .role(Role::Button)
            .aria_label(story.text.clone())
            .mx(px(6.))
            .py(px(4.))
            .pr(px(6.))
            .pl(px(6. + 14. * story.depth.min(12) as f32))
            .rounded(px(6.))
            .text_size(px(12.5))
            .cursor_pointer()
            .when(on, |d| d.bg(alpha(theme.accent, 0.16)))
            .when(!on, |d| d.hover(move |s| s.bg(hover)))
            // 説明できない行は、コードのまま見せる。
            .when(!story.known, |d| {
                d.font_family("BIZ UDGothic").text_size(px(12.)).text_color(theme.sub)
            })
            .child(story.text.clone())
            .on_click(cx.listener(move |this, _, _, cx| this.pick_story(index, cx)))
            .into_any_element()
    }

    fn code_view(&self, page: &Page, module: &Module, cx: &mut Context<Self>) -> AnyElement {
        let rows = cx.processor(|this, range: std::ops::Range<usize>, _, _| {
            range.map(|line| this.code_row(line)).collect::<Vec<_>>()
        });
        // 一番長い行に合わせて、横にも動かせるようにする。
        let longest = module.lines.iter().enumerate().max_by_key(|(_, line)| line.len());
        uniform_list("macro-code", module.lines.len(), rows)
            .with_width_from_item(longest.map(|(at, _)| at))
            .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
            .track_scroll(&page.code)
            .size_full()
            .into_any_element()
    }

    fn code_row(&self, line: usize) -> AnyElement {
        let theme = self.theme;
        let page = self.macros.page.as_ref();
        let found = page.and_then(|page| {
            let (module, procedure) = pair(self.project()?, page.at)?;
            Some((page, module.lines.get(line)?, procedure))
        });
        let Some((page, text, procedure)) = found else { return div().into_any_element() };
        let on = page.picked.as_ref().is_some_and(|picked| picked.lines.contains(&line));
        div()
            .h(px(CODE_ROW))
            .min_w_full()
            .pr(px(12.))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .font_family("BIZ UDGothic")
            .text_size(px(12.))
            .when(on, |d| d.bg(alpha(theme.accent, 0.16)))
            // 選んだ手続きの外は、薄くする。
            .when(!procedure.lines.contains(&line), |d| d.text_color(theme.sub))
            .child(
                div()
                    .flex_none()
                    .w(px(44.))
                    .pr(px(10.))
                    .text_right()
                    .text_color(theme.sub)
                    .child((line + 1).to_string()),
            )
            .child(text.replace('\t', "    "))
            .into_any_element()
    }
}

fn pair(project: &Project, (module, procedure): (usize, usize)) -> Option<(&Module, &Procedure)> {
    let module = project.modules.get(module)?;
    Some((module, module.procedures.get(procedure)?))
}

/// 読み直した後の画面。中身が同じなら、選んだ所と見ている所を保つ。
fn follow(page: Page, old: &Project, now: &Project) -> Option<Page> {
    let (module, procedure) = pair(old, page.at)?;
    if pair(now, page.at).is_some_and(|(m, _)| m.name == module.name && m.lines == module.lines) {
        return Some(page);
    }
    let m = now.modules.iter().position(|m| m.name == module.name)?;
    let same = |p: &Procedure| p.name == procedure.name && p.kind == procedure.kind;
    let p = now.modules[m].procedures.iter().position(same)?;
    Some(Page::new((m, p), &now.modules[m].procedures[p], page.tab))
}

fn kind_name(kind: ModuleKind) -> &'static str {
    match kind {
        ModuleKind::Standard => "標準モジュール",
        ModuleKind::Class => "クラス",
        ModuleKind::Document => "ブック・シート",
        ModuleKind::Form => "フォーム",
    }
}

/// 箱が見えていなければ、中央に来るように動かす。
fn reveal(flow: &ScrollHandle, node: &Node) {
    let (seen, offset, most) = (flow.bounds().size, flow.offset(), flow.max_offset());
    let place = |start: f32, size: f32, seen: f32, offset: f32, most: f32| {
        if start >= -offset && start + size <= seen - offset {
            offset
        } else {
            -(start + size / 2. - seen / 2.).clamp(0., most.max(0.))
        }
    };
    let (w, h) = (seen.width.as_f32(), seen.height.as_f32());
    if h <= 0. {
        return;
    }
    let x = place(node.x, node.width, w, offset.x.as_f32(), most.x.as_f32());
    let y = place(node.y, node.height, h, offset.y.as_f32(), most.y.as_f32());
    flow.set_offset(point(px(x), px(y)));
}

fn paint_flow(
    chart: &Chart,
    picked: Option<usize>,
    theme: &Theme,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let seen = window.content_mask().bounds;
    let at = |(x, y): (f32, f32)| bounds.origin + point(px(x), px(y));
    let mut trace = |points: &[(f32, f32)], fill: bool, width: f32, color: gpui::Hsla| {
        let (Some(first), Some(rest)) = (points.first(), points.get(1..)) else { return };
        let mut builder = if fill { PathBuilder::fill() } else { PathBuilder::stroke(px(width)) };
        builder.move_to(at(*first));
        rest.iter().for_each(|point| builder.line_to(at(*point)));
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    };
    let visible = |top: f32, bottom: f32| {
        at((0., bottom)).y >= seen.top() && at((0., top)).y <= seen.bottom()
    };
    let line = gpui::Hsla::from(theme.sub).opacity(0.7);
    for edge in &chart.edges {
        let ys = edge.points.iter().map(|(_, y)| *y);
        if !visible(ys.clone().fold(f32::MAX, f32::min), ys.fold(0., f32::max)) {
            continue;
        }
        trace(&edge.points, false, 1., line);
        if let Some(head) = edge.head() {
            trace(&[head[0], head[1], head[2], head[0]], true, 0., line);
        }
    }
    for (index, node) in chart.nodes.iter().enumerate() {
        if !visible(node.y, node.y + node.height) {
            continue;
        }
        let (fill, border) = match node.kind {
            NodeKind::Choice | NodeKind::Loop => (alpha(theme.accent, 0.12), theme.accent.into()),
            NodeKind::Jump | NodeKind::Trap => {
                (alpha(theme.warning, 0.14), gpui::Hsla::from(theme.warning))
            }
            _ => (theme.ink(0.05), line),
        };
        let mut outline = if node.is_round() { rounded(node) } else { node.outline().to_vec() };
        outline.push(outline[0]);
        let on = picked == Some(index);
        trace(&outline, true, 0., if on { alpha(theme.accent, 0.28) } else { fill });
        trace(
            &outline,
            false,
            if on { 2. } else { 1. },
            if on { theme.accent.into() } else { border },
        );
        if node.kind == NodeKind::Call {
            for x in [node.x + 5., node.x + node.width - 5.] {
                trace(&[(x, node.y), (x, node.y + node.height)], false, 1., border);
            }
        }
    }
}

/// 両端の丸い形を、短い線で近づけたもの。
fn rounded(node: &Node) -> Vec<(f32, f32)> {
    let radius = node.height / 2.;
    let middle = node.y + radius;
    let arc = |x: f32, from: f32| {
        (0..=12).map(move |step| {
            let angle = from + std::f32::consts::PI * step as f32 / 12.;
            (x + radius * angle.cos(), middle + radius * angle.sin())
        })
    };
    let half = std::f32::consts::FRAC_PI_2;
    let right = node.x + node.width - radius;
    arc(right, -half).chain(arc(node.x + radius, half)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reread_page_shows_the_new_code() {
        let project = |code: &str| Project::from_code("m", code);
        let old = project("Sub a()\nx = 1\nEnd Sub\nSub b()\nEnd Sub\n");
        let page = || {
            let mut page = Page::new((0, 0), pair(&old, (0, 0)).unwrap().1, Tab::Story);
            page.picked = Some(Picked { ids: 1..=1, lines: 1..=1, node: None });
            page
        };
        assert!(follow(page(), &old, &old.clone()).unwrap().picked.is_some());
        // 前に別の手続きが入り、中身も増えた。
        let now = project("Sub b()\nEnd Sub\nSub a()\nx = 1\ny = 2\nEnd Sub\n");
        let found = follow(page(), &old, &now).unwrap();
        assert_eq!((found.at, found.tab), ((0, 1), Tab::Story));
        assert!(found.picked.is_none());
        assert_eq!(found.story.item_count(), 2);
        assert!(follow(page(), &old, &project("Sub b()\nEnd Sub\n")).is_none());
    }
}
