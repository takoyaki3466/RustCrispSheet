//! TableEditor の画面。

pub mod editor;
pub mod glass;
pub mod input;
pub mod settings;
pub mod system;
pub mod theme;
pub mod views;
pub mod widgets;

pub fn run() {
    gpui_platform::application().run(|cx| {
        cx.set_reduce_motion(!system::animations_enabled());
        input::bind_keys(cx);
        views::open(cx);
    });
}
