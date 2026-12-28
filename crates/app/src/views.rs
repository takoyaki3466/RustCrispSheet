//! 窓の骨組み。左に浮いたサイドバー、上に操作、残りが本文。
//! 項目と本文を、作るツールに合わせて書き換えて使う。

use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, ClickEvent, Context, Div, FontWeight, MouseButton,
    Role, SharedString, Stateful, TitlebarOptions, Window, WindowBounds, WindowControlArea,
    WindowOptions, div, prelude::*, px, size,
};

use crate::glass::surface;
use crate::settings::Settings;
use crate::theme::{Theme, alpha};
use crate::widgets::{button, capsule, drawing, glyph, icon, icon_button, motion};

const NAME: &str = "TableEditor";
/// 窓の端と、浮いた部品の間。
const EDGE: f32 = 12.;
const SIDEBAR: f32 = 157.;
const HEADER: f32 = 64.;
const ROW: f32 = 34.;

const PAGES: [&str; 1] = ["Sheet1"];

pub fn open(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(NAME.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(820.), px(480.))),
        ..Default::default()
    };
    let opening = cx.open_window(options, |window, cx| cx.new(|_| Root::new(window)));
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            eprintln!("窓を開けない: {error}");
        }
    })
    .detach();
}

pub struct Root {
    settings: Settings,
    theme: Theme,
    page: usize,
    options_open: bool,
}

impl Root {
    fn new(window: &Window) -> Self {
        let settings = Settings::default();
        let theme = Theme::current(&settings, window.appearance());
        Self { settings, theme, page: 0, options_open: false }
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let entry = |id: &'static str| {
            div()
                .id(id)
                .aria_label(id)
                .relative()
                .h(px(ROW))
                .px(px(12.))
                .rounded(px(10.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
        };
        let hover = theme.ink(0.05);
        let entries: Vec<_> = PAGES
            .into_iter()
            .enumerate()
            .map(|(number, name)| {
                let on = number == self.page;
                entry(name)
                    .role(Role::Tab)
                    .aria_selected(on)
                    .when(!on, |d| d.hover(move |style| style.bg(hover)))
                    .child(div().min_w_0().truncate().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.page = number;
                        cx.notify();
                    }))
            })
            .collect();
        // 選んだ項目の下地。ほかの項目へ移ると、滑って付いてくる。
        let mark =
            div().absolute().left_0().right_0().h(px(ROW)).rounded(px(10.)).bg(theme.ink(0.08));
        let mark = mark.with_spring(
            "mark",
            motion::spring(self.page as f32).with_epsilon(0.002),
            |d, at| d.top(px(at * (ROW + 2.))),
        );
        div()
            .absolute()
            .left(px(EDGE))
            .top(px(EDGE))
            .bottom(px(EDGE))
            .w(px(SIDEBAR))
            .rounded(px(18.))
            .child(surface(&theme, true, 18.))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .flex_col()
                    .p(px(10.))
                    .child(
                        div()
                            .h(px(40.))
                            .px(px(12.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(NAME),
                    )
                    .child(
                        div()
                            .id("pages")
                            .flex_1()
                            .min_h_0()
                            .mt(px(8.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .relative()
                            .gap(px(2.))
                            .child(mark)
                            .children(entries),
                    )
                    .child(
                        entry("設定")
                            .role(Role::Button)
                            .hover(move |style| style.bg(hover))
                            .child(drawing(drawing::SETTINGS, 17., theme.sub))
                            .child("設定")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.options_open = true;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn header(&self, window: &Window) -> Div {
        let theme = self.theme;
        let caption = |id: &'static str, glyph, area, hover: gpui::Hsla| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(id)
                .window_control_area(area)
                .relative()
                .w(px(40.))
                .h_full()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .hover(move |style| style.bg(hover))
                .child(icon(glyph, 10.))
        };
        let restore = if window.is_maximized() { glyph::RESTORE } else { glyph::MAXIMIZE };
        div()
            .absolute()
            .top_0()
            .left(px(EDGE * 2. + SIDEBAR))
            .right_0()
            .h(px(HEADER))
            .pt(px(EDGE))
            .pr(px(EDGE))
            .flex()
            .items_start()
            .gap(px(10.))
            // 左寄せの操作は、ここに capsule でまとめて置く。
            .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
            // 主となる操作は1つだけ。高さをカプセルにそろえる。
            .child(button("main", "保存", true, &theme).h(px(40.)).rounded_full())
            .child(
                capsule(&theme)
                    .child(caption(
                        "最小化",
                        glyph::MINIMIZE,
                        WindowControlArea::Min,
                        theme.ink(0.07),
                    ))
                    .child(caption("最大化", restore, WindowControlArea::Max, theme.ink(0.07)))
                    .child(caption(
                        "閉じる",
                        glyph::CLOSE,
                        WindowControlArea::Close,
                        alpha(theme.danger, 0.75),
                    )),
            )
    }

    fn options(&self, cx: &mut Context<Self>) -> AnyElement {
        let close = cx.listener(|this, _: &ClickEvent, _, cx| {
            this.options_open = false;
            cx.notify();
        });
        // 行は line("見出し") に、segments・switch・slider を添えて足す。
        centered("options", sheet("options-card", "設定", &self.theme, close))
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme = Theme::current(&self.settings, window.appearance());
        let theme = self.theme;
        // 描く順が重なりの順。ガラスの下に見せたいものを先に置く。
        div()
            .id("root")
            .relative()
            .size_full()
            .bg(theme.base)
            .text_color(theme.text)
            .text_size(px(13.5))
            .font_family("Yu Gothic UI")
            .child(
                div()
                    .absolute()
                    .left(px(EDGE * 2. + SIDEBAR))
                    .right(px(EDGE))
                    .top(px(HEADER))
                    .bottom(px(EDGE))
                    .child(PAGES[self.page]),
            )
            .child(self.header(window))
            .child(self.sidebar(cx))
            .when(self.options_open, |d| d.child(self.options(cx)))
    }
}

/// 確認や設定の画面。ガラスではなく、不透明な面にする。
pub fn sheet(
    id: &'static str,
    title: &'static str,
    theme: &Theme,
    close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Dialog)
        .aria_label(title)
        .w(px(460.))
        .max_h_full()
        .overflow_y_scroll()
        .p(px(24.))
        .rounded(px(20.))
        .bg(theme.card)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .child(
            div()
                .pb(px(12.))
                .flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(icon_button("close", glyph::CLOSE, "閉じる", false, theme).on_click(close)),
        )
}

/// 見出しのある1行。
pub fn line(label: impl Into<SharedString>) -> Div {
    div()
        .min_h(px(40.))
        .flex()
        .items_center()
        .gap(px(16.))
        .child(div().w(px(84.)).flex_none().child(label.into()))
}

/// 後ろを暗くして、窓の中央に出す。
pub fn centered(id: &'static str, card: Stateful<Div>) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .p(px(EDGE * 2.))
        .occlude()
        .bg(gpui::black().opacity(0.22))
        .flex()
        .items_center()
        .justify_center()
        .child(
            card.with_animation("card", motion::ease(360), |d, part| d.mt(px(18. * (1. - part)))),
        )
        .with_animation(id, motion::ease(260), |d, part| d.opacity(part))
        .into_any_element()
}
