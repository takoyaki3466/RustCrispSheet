//! 画像と図形の画面（Q5）。重ねて描くもの、追加と設定の操作盤、図形の中の文字の欄。

use std::cell::Cell as StdCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, ClipboardEntry, ClipboardItem, Context, Focusable, MouseButton,
    PathPromptOptions, Pixels, Point, Role, Window, canvas, deferred, div, prelude::*, px,
};
use rust_crisp_sheet_core::chart::Placement;
use rust_crisp_sheet_core::figure::{Body, Order, Picture, Shape, ShapeKind};
use rust_crisp_sheet_core::style::Color;

use crate::figures;
use crate::grid::commands::CommandId;
use crate::grid::figures::FigureMove;
use crate::grid::geometry::{COL_HEADER_HEIGHT, ROW_HEADER_WIDTH};
use crate::grid::m6::ChartBox;
use crate::grid::sections::Section;
use crate::grid::style_ui::COLOR_SWATCHES;
use crate::imaging::{self, Shown};
use crate::pen::Pen;
use crate::views::Root;
use crate::views::panels::{chip, section_title, swatch_btn};
use crate::views::rail::{stack, titled, wide_button};
use crate::widgets::{button, choices};

pub(crate) const SHAPES: [ShapeKind; 6] = [
    ShapeKind::Rect,
    ShapeKind::Rounded,
    ShapeKind::Ellipse,
    ShapeKind::Line,
    ShapeKind::Arrow,
    ShapeKind::TextBox,
];
const WIDTHS: [(&str, f32); 4] = [("細い", 0.75), ("普通", 1.5), ("太い", 3.), ("極太", 6.)];
const SIZES: [f32; 8] = [9., 11., 14., 18., 24., 32., 48., 72.];
const ORDERS: [(&str, Order); 4] = [
    ("最前面へ", Order::Front),
    ("前へ", Order::Forward),
    ("後ろへ", Order::Backward),
    ("最背面へ", Order::Back),
];
/// 入れたときの、いちばん大きい大きさ。これより大きい画像は縮めて置く。
const FIRST_SIZE: (f32, f32) = (640., 480.);
/// 読み込むファイルの大きさの上限。
const MAX_FILE: u64 = 256 << 20;
/// 文字の欄の、いちばん小さい大きさ。
const EDITOR: (f32, f32) = (160., 60.);

/// 図形の中の文字を打っている所。
#[derive(Clone, Debug)]
pub(crate) struct FigureText {
    doc: u64,
    sheet: usize,
    id: u32,
    /// 入れられなかった。直すか閉じるまで、自動では入れ直さない。
    failed: bool,
}

#[derive(Default)]
pub(crate) struct FiguresView {
    pub(crate) text: Option<FigureText>,
    /// 文字の欄を描いた所。
    pub(crate) card: Rc<StdCell<Bounds<Pixels>>>,
}

/// 画像として入れるファイルか。
pub(crate) fn is_picture(path: &Path) -> bool {
    let end = path.extension().and_then(|end| end.to_str()).unwrap_or_default().to_lowercase();
    matches!(end.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tif" | "tiff" | "webp")
}

fn read_picture(path: &Path) -> Result<Picture, String> {
    let bad = |_| "この画像を開けません".to_owned();
    if std::fs::metadata(path).map_err(bad)?.len() > MAX_FILE {
        return Err("大きすぎる画像です".to_owned());
    }
    imaging::import(std::fs::read(path).map_err(bad)?)
}

fn first_size(picture: &Picture) -> (f32, f32) {
    let (width, height) = picture.pixels();
    let (width, height) = (width as f32, height as f32);
    let scale = (FIRST_SIZE.0 / width).min(FIRST_SIZE.1 / height).min(1.);
    ((width * scale).max(1.), (height * scale).max(1.))
}

impl Root {
    fn told(&mut self, done: Result<(), impl ToString>, cx: &mut Context<Self>) {
        match done {
            Ok(()) => self.workspace.clear_notice(),
            Err(error) => self.workspace.set_error(error.to_string()),
        }
        cx.notify();
    }

    // ---- 追加 ----

    pub(crate) fn insert_shape(
        &mut self,
        kind: ShapeKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_edit(window, cx) {
            return;
        }
        let done = self.workspace.insert_shape(kind);
        let made = done.is_ok();
        self.told(done, cx);
        window.focus(&self.grid_focus, cx);
        if made {
            self.open_section(Section::Chart, window, cx);
            if kind == ShapeKind::TextBox {
                self.edit_figure_text(window, cx);
            }
        }
    }

    pub(crate) fn pick_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_edit(window, cx) {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("画像を選ぶ".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = receiver.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |root, window, cx| {
                    root.add_picture(move || read_picture(&path), None, window, cx);
                });
            }
        })
        .detach();
    }

    /// 落とした画像を、落とした所に置く。
    pub(crate) fn drop_picture(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_modal() || !self.leave_edit(window, cx) {
            return;
        }
        let (at, bounds) = (window.mouse_position(), self.grid.bounds.get());
        let inside = bounds.contains(&at)
            && at.x - bounds.origin.x > px(ROW_HEADER_WIDTH)
            && at.y - bounds.origin.y > px(COL_HEADER_HEIGHT);
        let place = inside.then(|| {
            rust_crisp_sheet_core::figure::placed(self.grid.cell_at(&self.workspace, at), 0., 0.)
        });
        self.add_picture(move || read_picture(&path), place, window, cx);
    }

    /// 画像を裏で読み、終わったら置く。
    fn add_picture(
        &mut self,
        read: impl FnOnce() -> Result<Picture, String> + Send + 'static,
        place: Option<Placement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let doc = self.workspace.doc();
        let here = (doc.id, doc.active_sheet);
        let task = cx.background_executor().spawn(async move { read() });
        cx.spawn_in(window, async move |this, cx| {
            let read = task.await;
            let _ = this.update_in(cx, |root, window, cx| {
                let doc = root.workspace.doc();
                let done = match read {
                    // 読む間に、ほかのシートへ移った。
                    Ok(_) if (doc.id, doc.active_sheet) != here => {
                        Err("シートを移ったので、画像を入れませんでした".to_owned())
                    }
                    Ok(picture) => {
                        let size = first_size(&picture);
                        let body = Body::Picture(picture);
                        root.workspace
                            .insert_figure(body, size, place)
                            .map_err(|error| error.to_string())
                    }
                    Err(error) => Err(error),
                };
                let made = done.is_ok();
                root.told(done, cx);
                if made {
                    root.open_section(Section::Chart, window, cx);
                }
            });
        })
        .detach();
    }

    /// クリップボードの画像か、画像のファイルを貼る。なければ `false`。
    pub(crate) fn paste_picture(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    let bytes = image.bytes.clone();
                    self.add_picture(move || imaging::import(bytes), None, window, cx);
                    return true;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    if let Some(path) = paths.paths().iter().find(|path| is_picture(path)) {
                        let path = path.clone();
                        self.add_picture(move || read_picture(&path), None, window, cx);
                        return true;
                    }
                }
                ClipboardEntry::String(_) => {}
            }
        }
        false
    }

    // ---- 描く準備 ----

    /// 見ているシートの画像を展開し、使わなくなったものを片付ける。描く前に呼ぶ。
    pub(crate) fn settle_figures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cache = self.grid.figures.clone();
        cache.borrow_mut().update(self.workspace.doc());
        let items = &cache.borrow().items;
        let pictures: Vec<&Picture> = items
            .iter()
            .filter_map(|figure| match &figure.body {
                Body::Picture(picture) => Some(picture),
                Body::Shape(_) => None,
            })
            .collect();
        // 印刷の画面は、ほかのシートの画像も使う。
        if self.print.is_none() {
            imaging::forget_others(&pictures, window, cx);
        }
        for picture in pictures {
            if imaging::find(picture).is_some() {
                continue;
            }
            imaging::keep(picture, Shown::Waiting);
            let (picture, svg) = (picture.clone(), cx.svg_renderer());
            cx.spawn(async move |this, cx| {
                let task = cx.background_executor().spawn(async move {
                    let shown = imaging::decode(&picture, svg);
                    (picture, shown)
                });
                let (picture, shown) = task.await;
                let _ = this.update(cx, |_, cx| {
                    // 待つ間に片付けたか、印刷が先に展開したものは、そのままにする。
                    if matches!(imaging::find(&picture), Some(Shown::Waiting)) {
                        imaging::keep(&picture, shown);
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    // ---- 重ねて描くもの ----

    pub(crate) fn figure_layer(&self) -> Vec<AnyElement> {
        let ws = &self.workspace;
        let cache = self.grid.figures.borrow();
        cache
            .items
            .iter()
            .filter_map(|figure| {
                let moving = ws.figure_preview.filter(|moving| moving.id == figure.id);
                let (place, turned) = match moving {
                    Some(FigureMove { place, turned, .. }) => (place, turned),
                    None => {
                        let sizes = &ws.doc().sheet_view().sizes;
                        let place = ChartBox::of(&figure.placement, sizes, ws.hidden_index());
                        (place, (false, false))
                    }
                };
                let (width, height) = (place.width as f32, place.height as f32);
                let (shown, extra) = match &figure.body {
                    Body::Picture(picture) => (imaging::find(picture), 0.),
                    // 線の太さと矢じりは、枠の外にも出る。
                    Body::Shape(shape) => (None, shape.width * 3. + 6.),
                };
                let item = figure.clone();
                let drawn = canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let inner = Bounds::from_corners(
                            bounds.origin + gpui::point(px(extra), px(extra)),
                            bounds.bottom_right() - gpui::point(px(extra), px(extra)),
                        );
                        let mut pen = Pen::screen(window, cx);
                        figures::paint(&item, turned, shown.clone(), inner, &mut pen);
                    },
                )
                .absolute()
                .left(px(-extra))
                .top(px(-extra))
                .w(px(width + extra * 2.))
                .h(px(height + extra * 2.));
                let selected = ws.selected_figure == Some(figure.id);
                let handles = selected.then(|| {
                    let corners = match &figure.body {
                        Body::Shape(shape) if shape.kind.is_line() => {
                            let flip = (shape.flip.0 != turned.0, shape.flip.1 != turned.1);
                            if flip.0 == flip.1 {
                                vec![(0., 0.), (1., 1.)]
                            } else {
                                vec![(0., 1.), (1., 0.)]
                            }
                        }
                        _ => CORNERS.to_vec(),
                    };
                    self.handles(corners, width, height)
                });
                let inner = div().child(drawn).children(handles.into_iter().flatten());
                self.on_grid(place, extra.max(8.), inner)
            })
            .collect()
    }

    // ---- 図形の中の文字 ----

    /// 選んだ図形の中の文字を打ち始める。
    pub(crate) fn edit_figure_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_modal() || self.is_any_editor_composing(cx) || !self.commit_note(cx) {
            return;
        }
        let Some(figure) = self.workspace.selected_figure() else { return };
        let Body::Shape(shape) = figure.body else { return };
        if shape.kind.is_line() {
            return;
        }
        let doc = self.workspace.doc();
        let (doc, sheet) = (doc.id, doc.active_sheet);
        self.figure_input
            .update(cx, |input, cx| input.set_text_silent(&shape.text, true, window, cx));
        window.focus(&self.figure_input.focus_handle(cx), cx);
        self.figures.text = Some(FigureText { doc, sheet, id: figure.id, failed: false });
        cx.notify();
    }

    /// 打った文字を入れる。入れられなければ、欄を残して `false`。
    pub(crate) fn commit_figure_text(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(edit) = self.figures.text.clone() else { return true };
        let text = self.figure_input.read(cx).text().replace("\r\n", "\n");
        cx.notify();
        self.workspace.wait_for_background();
        let index = self.workspace.doc_index_by_id(edit.doc);
        let done = index.map(|index| {
            self.workspace.docs[index].write_book(|book| {
                if book.figure(edit.sheet, edit.id).is_none() {
                    return Ok(());
                }
                book.change_figure(edit.sheet, edit.id, "図形の文字", |figure| {
                    if let Body::Shape(shape) = &mut figure.body {
                        shape.text = text;
                    }
                })
            })
        });
        match done {
            None | Some(Some(Ok(()))) => {
                self.figures.text = None;
                return true;
            }
            Some(Some(Err(error))) => self.workspace.set_error(error.to_string()),
            Some(None) => self.workspace.set_error("保存中のため変更できません"),
        }
        self.figures.text = Some(FigureText { failed: true, ..edit });
        false
    }

    /// 欄から離れたら、打った文字を入れる。
    pub(crate) fn settle_figure_text(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.figures.text else { return };
        let doc = self.workspace.doc();
        let away = !self.figure_input.focus_handle(cx).is_focused(window)
            || (edit.doc, edit.sheet) != (doc.id, doc.active_sheet);
        if away && !edit.failed {
            self.commit_figure_text(cx);
        }
    }

    pub(crate) fn press_outside_figure_text(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.figures.text.is_some() && !self.figures.card.get().contains(&at) {
            self.commit_figure_text(cx);
        }
    }

    pub(crate) fn is_writing_figure(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.figures.text.is_some() && self.figure_input.focus_handle(cx).is_focused(window)
    }

    /// 図形に重ねる、文字の欄。
    pub(crate) fn figure_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.figures.text.as_ref()?;
        let cache = self.grid.figures.borrow();
        let figure = cache.items.iter().find(|figure| figure.id == edit.id)?;
        let theme = self.theme;
        let ws = &self.workspace;
        let view = ws.doc().sheet_view();
        let place = ChartBox::of(&figure.placement, &view.sizes, ws.hidden_index());
        let (x, y, _) =
            place.on_screen(&view.sizes, view.scroll, ws.current_frozen(), ws.hidden_index());
        let (w, h) = self.grid.content_size();
        let width = (place.width as f32).max(EDITOR.0).min((w - 8.).max(40.));
        let height = (place.height as f32).max(EDITOR.1).min((h - 8.).max(30.));
        let left = x.min(ROW_HEADER_WIDTH + w - width - 4.).max(ROW_HEADER_WIDTH + 4.);
        let top = y.min(COL_HEADER_HEIGHT + h - height - 4.).max(COL_HEADER_HEIGHT + 4.);
        self.figure_input.update(cx, |input, _| input.set_colors(theme.sub, theme.accent));
        let card = self.figures.card.clone();
        let made = div()
            .id("figure-text")
            .role(Role::Group)
            .aria_label("図形の中の文字")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(9.))
            .bg(theme.card)
            .border_2()
            .border_color(theme.accent)
            .text_size(px(13.))
            .line_height(px(20.))
            .overflow_y_scroll()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                canvas(move |bounds, _, _| card.set(bounds), |_, (), _, _| {}).absolute().inset_0(),
            )
            .child(self.figure_input.clone());
        Some(deferred(made).into_any_element())
    }

    // ---- 操作盤 ----

    pub(crate) fn new_figure_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        stack("figure-new")
            .child(wide_button("picture-new", "画像を選ぶ", &theme).on_click(cx.listener(
                |this, _, window, cx| this.execute_command(CommandId::InsertPicture, window, cx),
            )))
            .child(choices(3).children(SHAPES.iter().enumerate().map(|(i, &kind)| {
                chip(("shape-new", i), kind.name(), false, &theme).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.execute_command(CommandId::InsertShape(kind), window, cx);
                    },
                ))
            })))
            .into_any_element()
    }

    fn change_shape(
        &mut self,
        label: &'static str,
        change: impl FnOnce(&mut Shape),
        cx: &mut Context<Self>,
    ) {
        let done = self.workspace.change_figure(label, |figure| {
            if let Body::Shape(shape) = &mut figure.body {
                change(shape);
            }
        });
        self.told(done, cx);
    }

    /// 色の並び。
    fn shape_colors(
        &self,
        id: &'static str,
        label: &'static str,
        now: Option<Color>,
        set: fn(&mut Shape, Color),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        choices(7)
            .children(COLOR_SWATCHES.iter().enumerate().map(|(i, &(name, color))| {
                swatch_btn((id, i), name, color, now == Some(color), &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.change_shape(label, |shape| set(shape, color), cx);
                    },
                ))
            }))
            .into_any_element()
    }

    pub(crate) fn figure_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let figure = self.workspace.selected_figure()?;
        let mut panel = stack("figure-panel")
            .child(div().text_size(px(13.)).truncate().child(figure.name.clone()));
        match &figure.body {
            Body::Picture(_) => {
                panel = panel.child(
                    wide_button("picture-size", "元の縦横の比に戻す", &theme).on_click(
                        cx.listener(|this, _, _, cx| {
                            let done =
                                this.workspace.change_figure("画像の大きさ", |figure| {
                                    let Body::Picture(picture) = &figure.body else { return };
                                    let (width, height) = picture.pixels();
                                    let [left, top, right, bottom] = picture.crop;
                                    let seen_x = width as f32 * (1. - left - right).max(0.01);
                                    let seen_y = height as f32 * (1. - top - bottom).max(0.01);
                                    figure.placement.height =
                                        figure.placement.width * seen_y / seen_x.max(1e-3);
                                });
                            this.told(done, cx);
                        }),
                    ),
                );
            }
            Body::Shape(shape) => {
                if !shape.kind.is_line() {
                    panel = panel
                        .child(titled(
                            "塗り",
                            "shape-fill-none",
                            "塗りなし",
                            &theme,
                            cx.listener(|this, _, _, cx| {
                                this.change_shape("図形の塗り", |shape| shape.fill = None, cx);
                            }),
                        ))
                        .child(self.shape_colors(
                            "shape-fill",
                            "図形の塗り",
                            shape.fill,
                            |shape, color| shape.fill = Some(color),
                            cx,
                        ))
                        .child(titled(
                            "線",
                            "shape-line-none",
                            "線なし",
                            &theme,
                            cx.listener(|this, _, _, cx| {
                                this.change_shape("図形の線", |shape| shape.line = None, cx);
                            }),
                        ));
                } else {
                    panel = panel.child(section_title("線", &theme));
                }
                panel = panel
                    .child(self.shape_colors(
                        "shape-line",
                        "図形の線",
                        shape.line,
                        |shape, color| shape.line = Some(color),
                        cx,
                    ))
                    .child(choices(4).children(WIDTHS.iter().enumerate().map(
                        |(i, &(name, width))| {
                            let on = (shape.width - width).abs() < 0.05;
                            chip(("shape-width", i), name, on, &theme).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.change_shape("線の太さ", |shape| shape.width = width, cx);
                                },
                            ))
                        },
                    )));
                if !shape.kind.is_line() {
                    panel = panel
                        .child(titled(
                            "文字",
                            "shape-text",
                            "文字を打つ",
                            &theme,
                            cx.listener(|this, _, window, cx| this.edit_figure_text(window, cx)),
                        ))
                        .child(self.shape_colors(
                            "shape-ink",
                            "図形の文字の色",
                            Some(shape.text_color),
                            |shape, color| shape.text_color = color,
                            cx,
                        ))
                        .child(choices(4).children(SIZES.iter().enumerate().map(|(i, &size)| {
                            let on = (shape.text_size - size).abs() < 0.2;
                            chip(("shape-size", i), format!("{size:.0}"), on, &theme).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.change_shape(
                                        "図形の文字の大きさ",
                                        |shape| shape.text_size = size,
                                        cx,
                                    );
                                }),
                            )
                        })));
                }
            }
        }
        let panel = panel
            .child(section_title("重なりの順", &theme))
            .child(choices(2).children(ORDERS.iter().enumerate().map(|(i, &(name, order))| {
                chip(("figure-order", i), name, false, &theme).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let done = this.workspace.order_figure(order);
                        this.told(done, cx);
                    },
                ))
            })))
            .child(div().flex().justify_end().child(
                button("figure-remove", "削除", false, &theme).on_click(cx.listener(
                    |this, _, window, cx| {
                        let done = this.workspace.remove_figure().map(|_| ());
                        this.told(done, cx);
                        window.focus(&this.grid_focus, cx);
                    },
                )),
            ));
        Some(panel.into_any_element())
    }
}

/// 大きさを変える、8つのつまみ。
pub(crate) const CORNERS: [(f32, f32); 8] =
    [(0., 0.), (0.5, 0.), (1., 0.), (0., 0.5), (1., 0.5), (0., 1.), (0.5, 1.), (1., 1.)];
