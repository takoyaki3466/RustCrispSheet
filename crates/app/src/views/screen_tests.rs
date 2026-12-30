//! 画面を通した操作テスト。見えない窓に本物の画面を作り、キーとマウスを GPUI の入口から渡す。
//! 窓はスレッドをまたげないので、1つのテストの中で順に確かめる。

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AsyncApp, Entity, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, Window, point, px, size,
};
use rust_crisp_sheet_core::address::Pos;
use rust_crisp_sheet_core::{Area, Value, sort};

use super::history::VersionUse;
use super::{EDGE, HEADER, PANEL, RAIL, Root};
use crate::grid::commands::CommandId;
use crate::grid::document::cell_edit_text;
use crate::grid::m4::SidePanel;
use crate::grid::m5::enter_text;
use crate::grid::sections::{Group, Section};
use crate::grid::state::EditOrigin;

struct Screen {
    window: AnyWindowHandle,
    root: Entity<Root>,
    cx: AsyncApp,
}

impl Screen {
    /// 1つの操作の後に、描き直す。描く途中の不具合も見つける。
    fn draw(&mut self) {
        self.window.update(&mut self.cx, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
    }

    fn keys(&mut self, keys: &str) {
        for key in keys.split(' ') {
            let os = gpui::OperatingSystem::Windows;
            let key = Keystroke::parse_with_os(key, os).unwrap();
            self.window
                .update(&mut self.cx, |_, window, cx| window.dispatch_keystroke(key, cx))
                .unwrap();
            self.draw();
        }
    }

    fn click(&mut self, x: f32, y: f32) {
        self.click_with(MouseButton::Left, x, y);
    }

    fn click_with(&mut self, button: MouseButton, x: f32, y: f32) {
        self.mouse(button, Modifiers::default(), 1, &[(x, y)]);
    }

    /// `path` の始めで押し、順に動かして、終わりで離す。
    fn mouse(
        &mut self,
        button: MouseButton,
        modifiers: Modifiers,
        click_count: usize,
        path: &[(f32, f32)],
    ) {
        let at = |(x, y): (f32, f32)| point(px(x), px(y));
        let (start, end) = (at(path[0]), at(path[path.len() - 1]));
        let down =
            MouseDownEvent { button, position: start, modifiers, click_count, first_mouse: false };
        self.event(PlatformInput::MouseDown(down));
        for &position in &path[1..] {
            let (position, pressed_button) = (at(position), Some(button));
            self.event(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button,
                modifiers,
            }));
        }
        self.event(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: end,
            modifiers,
            click_count,
        }));
    }

    fn hover(&mut self, x: f32, y: f32) {
        self.event(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: None,
            modifiers: Modifiers::default(),
        }));
    }

    fn event(&mut self, event: PlatformInput) {
        self.window.update(&mut self.cx, |_, window, cx| window.dispatch_event(event, cx)).unwrap();
        self.draw();
    }

    /// 範囲の、窓の中での左上と右下。
    fn edges(&mut self, area: &str) -> [(f32, f32); 2] {
        let area = Area::parse(area).unwrap();
        self.with(|root, _| {
            let rect = root.grid.area_rect(&root.workspace, area);
            let origin = root.grid.bounds.get().origin;
            let (x, y) = (origin.x.as_f32() + rect.x, origin.y.as_f32() + rect.y);
            [(x, y), (x + rect.width, y + rect.height)]
        })
    }

    fn middle(&mut self, area: &str) -> (f32, f32) {
        let [(left, top), (right, bottom)] = self.edges(area);
        ((left + right) / 2., (top + bottom) / 2.)
    }

    /// 表のセルを、順に押したまま通る。
    fn pick(&mut self, held: Modifiers, click_count: usize, cells: &[&str]) {
        let path: Vec<_> = cells.iter().map(|cell| self.middle(cell)).collect();
        self.mouse(MouseButton::Left, held, click_count, &path);
    }

    fn typed(&mut self) -> String {
        self.with(|root, cx| {
            let edit = root.workspace.editing.as_ref().expect("打っていない");
            for input in [&root.cell_input, &root.formula_input] {
                assert_eq!(input.read(cx).text(), edit.text);
            }
            edit.text.clone()
        })
    }

    /// 機能の列を、マウスで押す。
    fn press(&mut self, section: Section) {
        let (_, height) = self.size();
        let x = EDGE + RAIL / 2.;
        let y = match section {
            Section::Settings => height - EDGE - 6. - 25.,
            _ => EDGE + 6. + 52. * section as usize as f32 + 25.,
        };
        self.click(x, y);
    }

    fn size(&mut self) -> (f32, f32) {
        let size = self.window.update(&mut self.cx, |_, window, _| window.viewport_size()).unwrap();
        (size.width.as_f32(), size.height.as_f32())
    }

    fn with<R>(&mut self, run: impl FnOnce(&mut Root, &mut gpui::Context<Root>) -> R) -> R {
        let root = self.root.clone();
        self.cx.update(|cx| root.update(cx, run))
    }

    fn command(&mut self, id: CommandId) {
        let root = self.root.clone();
        self.window
            .update(&mut self.cx, |_, window, cx| {
                root.update(cx, |root, cx| root.execute_command(id, window, cx));
            })
            .unwrap();
        self.draw();
    }

    fn cell(&mut self) -> Pos {
        self.with(|root, _| root.workspace.active_cell())
    }

    fn text(&mut self, row: u32, column: u32) -> String {
        self.with(|root, _| {
            let doc = root.workspace.doc();
            doc.read_book(|b| cell_edit_text(b, doc.active_sheet, Pos::new(row, column))).unwrap()
        })
    }

    /// 裏の読み書きが終わり、`ready` になるまで待つ。
    async fn until(&mut self, what: &str, ready: impl Fn(&Root) -> bool) {
        for _ in 0..400 {
            if self.with(|root, _| root.file_job.is_none() && ready(root)) {
                self.draw();
                return;
            }
            self.cx.background_executor().timer(Duration::from_millis(20)).await;
            self.draw();
        }
        let state = self.with(|root, _| {
            let view = &root.history;
            let (section, trouble) = (root.settings.section, root.macros.trouble());
            let notice = &root.workspace.notice;
            format!("{notice:?} {section:?} {trouble:?} {:?} {:?}", view.counts(), view.found())
        });
        panic!("終わらない: {what} {state}");
    }

    fn section(&mut self) -> (Option<Section>, Option<SidePanel>) {
        self.with(|root, _| (root.settings.section, root.workspace.side_panel))
    }
}

/// 見えない窓を作って `run` を動かす。失敗は、呼び出し元へ伝える。
fn on_screen(width: f32, height: f32, run: impl FnOnce(&mut Screen) + Send + 'static) {
    on_screen_waiting(width, height, async move |s: &mut Screen| run(s));
}

/// 途中で、裏の読み書きが終わるのを待てる `on_screen`。
fn on_screen_waiting(width: f32, height: f32, run: impl AsyncFnOnce(&mut Screen) + Send + 'static) {
    let (send, receive) = mpsc::channel();
    // GPUI は、メイン以外のスレッドの終わりに片付けの順を誤ることがある。
    // 結果だけを受け取り、スレッドはテストが終わるまで残す。
    std::thread::spawn(move || {
        gpui_platform::application().run(move |cx: &mut App| {
            crate::input::bind_keys(cx);
            crate::grid::bind_keys(cx);
            cx.set_reduce_motion(true);
            let opening = super::open_window(None, false, cx);
            cx.spawn(async move |cx| {
                let window = opening.await.expect("窓を作れない");
                let root = window.update(cx, |_, _, cx| cx.entity()).unwrap();
                let mut screen = Screen { window: window.into(), root, cx: cx.clone() };
                let mut steps = Box::pin(async move {
                    let resize = |_, window: &mut Window, _: &mut App| {
                        window.resize(size(px(width), px(height)));
                    };
                    screen.window.update(&mut screen.cx, resize).unwrap();
                    // 同時に動くほかのテストが残した設定を、使わない。
                    screen.with(|root, _| {
                        root.settings = Default::default();
                        root.workspace.side_panel = None;
                    });
                    screen.draw();
                    run(&mut screen).await;
                });
                // 待つ前と後のどちらで失敗しても、呼び出し元へ伝える。
                let result = std::future::poll_fn(|cx| {
                    match catch_unwind(AssertUnwindSafe(|| steps.as_mut().poll(cx))) {
                        Ok(std::task::Poll::Pending) => std::task::Poll::Pending,
                        Ok(std::task::Poll::Ready(())) => std::task::Poll::Ready(Ok(())),
                        Err(panic) => std::task::Poll::Ready(Err(panic)),
                    }
                })
                .await;
                let _ = send.send(result);
            })
            .detach();
        });
    });
    match receive.recv_timeout(Duration::from_secs(60)) {
        Ok(Ok(())) => {}
        Ok(Err(panic)) => resume_unwind(panic),
        Err(error) => panic!("画面が答えない: {error}"),
    }
}

#[test]
fn keys_and_panels_work_on_the_screen() {
    on_screen(1280., 800., |s| {
        arrows_move_inside_the_text(s);
        up_and_down_commit_one_line(s);
        keys_in_the_formula_bar(s);
        rail_opens_and_closes_panels(s);
        shortcuts_open_their_section(s);
        folding_keeps_other_groups(s);
        every_section_draws(s);
        sheets_can_be_changed_below_the_table(s);
        panels_follow_the_sheet(s);
        closing_a_panel_keeps_typed_text(s);
        lines_in_a_cell(s);
        wide_field(s);
        long_text_scrolls(s);
        heights_are_kept(s);
        writing_with_new_panels(s);
    });
}

/// R1：マウスとキーのどちらでも、数式にセル参照を入れられる。
#[test]
fn references_are_picked_on_the_screen() {
    on_screen(1280., 800., |s| {
        fill_sample(s);
        formula_with_the_mouse(s);
        formula_with_the_keys(s);
        marks_change_with_f4(s);
        frames_change_the_formula(s);
        region_and_own_cell(s);
        references_to_another_sheet(s);
    });
}

/// 売上（B）と件数（C）の表。C4 は空。
fn fill_sample(s: &mut Screen) {
    let rows = [
        ["売上", "件数"],
        ["3200", "12"],
        ["1800", "8"],
        ["2600", ""],
        ["2900", "11"],
        ["1700", "6"],
    ];
    s.with(|root, _| {
        for (row, cells) in rows.iter().enumerate() {
            for (column, text) in cells.iter().enumerate() {
                root.workspace.select_cell(Pos::new(row as u32 + 1, column as u32 + 2), false);
                root.workspace.on_input_changed((*text).to_owned(), false, false);
                root.workspace.commit_edit().unwrap();
            }
        }
    });
    s.draw();
}

const NONE: Modifiers =
    Modifiers { control: false, alt: false, shift: false, platform: false, function: false };
const CTRL: Modifiers = Modifiers { control: true, ..NONE };
const SHIFT: Modifiers = Modifiers { shift: true, ..NONE };

fn formula_with_the_mouse(s: &mut Screen) {
    s.pick(NONE, 1, &["E2"]);
    s.keys("= s u m (");
    s.pick(NONE, 1, &["B2", "B4", "B6"]);
    assert_eq!(s.typed(), "=sum(B2:B6");
    // 入れた直後は、選び直すと置き換わる。
    s.pick(NONE, 1, &["B3"]);
    assert_eq!(s.typed(), "=sum(B3");
    s.pick(SHIFT, 1, &["B6"]);
    assert_eq!(s.typed(), "=sum(B3:B6");
    s.pick(CTRL, 1, &["C2", "C3"]);
    assert_eq!(s.typed(), "=sum(B3:B6,C2:C3");
    s.keys(") / c o u n t (");
    // ダブルクリックで、空のセルの手前まで広がる。
    s.pick(NONE, 1, &["C2"]);
    s.pick(NONE, 2, &["C2"]);
    assert_eq!(s.typed(), "=sum(B3:B6,C2:C3)/count(C2:C3");
    s.keys(") enter");
    assert_eq!(s.text(2, 5), "=SUM(B3:B6,C2:C3)/COUNT(C2:C3)");
    // 参照が入らない所で押したら、確定して移る。
    s.pick(NONE, 1, &["E3"]);
    s.keys("= 1");
    s.pick(NONE, 1, &["B2"]);
    assert_eq!((s.text(3, 5).as_str(), s.cell()), ("=1", Pos::new(2, 2)));
    // 行と列の見出し。
    s.pick(NONE, 1, &["E3"]);
    s.keys("= s u m (");
    let ((x, _), (_, y)) = (s.middle("B1"), s.middle("A3"));
    let grid = s.edges("A1:A1")[0];
    s.click(x, grid.1 - 10.);
    assert_eq!(s.typed(), "=sum(B:B");
    s.click(grid.0 - 10., y);
    assert_eq!(s.typed(), "=sum(3:3");
    s.keys("escape");
    assert_eq!(s.text(3, 5), "=1");
}

fn formula_with_the_keys(s: &mut Screen) {
    s.pick(NONE, 1, &["D2"]);
    s.keys("= s u m ( left left");
    assert_eq!(s.typed(), "=sum(B2");
    s.keys("ctrl-shift-down");
    assert_eq!(s.typed(), "=sum(B2:B6");
    s.keys(") / c o u n t ( left shift-down shift-down shift-down shift-down )");
    assert_eq!(s.typed(), "=sum(B2:B6)/count(C2:C6)");
    // 参照が入らない所の左右は、文字の中を動く。
    s.keys("left right enter");
    assert_eq!((s.text(2, 4).as_str(), s.cell()), ("=SUM(B2:B6)/COUNT(C2:C6)", Pos::new(3, 4)));
    // 矢印で選んでいる間の Tab は、確定する。
    // 「=」だけのときは推測した数式の候補が出て、上下はそちらを選ぶ。
    s.keys("= 2 * up tab");
    assert_eq!((s.text(3, 4).as_str(), s.cell()), ("=2*D2", Pos::new(3, 5)));
}

fn marks_change_with_f4(s: &mut Screen) {
    s.pick(NONE, 1, &["E4"]);
    s.keys("= 1 + left");
    assert_eq!(s.typed(), "=1+D4");
    for marks in ["$D$4", "D$4", "$D4", "D4", "$D$4"] {
        s.keys("f4");
        assert_eq!(s.typed(), format!("=1+{marks}"));
    }
    // 続けて選び直せる。
    s.keys("up");
    assert_eq!(s.typed(), "=1+D3");
    s.keys("escape");
}

fn frames_change_the_formula(s: &mut Screen) {
    s.pick(NONE, 1, &["E5"]);
    s.keys("= s u m ( left left left f4 ) * 2");
    assert_eq!(s.typed(), "=sum($B$5)*2");
    // 縁をつかんで動かす。`$` は残る。
    let [(left, top), _] = s.edges("B5");
    let (x, y) = s.middle("B5");
    let (to_x, to_y) = s.middle("C3");
    let from = (left + 20., top - 2.);
    s.mouse(MouseButton::Left, NONE, 1, &[from, (x, y), (to_x, to_y)]);
    assert_eq!(s.typed(), "=sum($C$3)*2");
    let held = s.with(|root, cx| root.cell_input.read(cx).selected_range());
    assert_eq!(held, 5..9);
    // 角をつかんで広げる。
    let [_, corner] = s.edges("C3");
    let to = s.middle("C6");
    s.mouse(MouseButton::Left, NONE, 1, &[(corner.0 - 1., corner.1 - 1.), to]);
    assert_eq!(s.typed(), "=sum($C$3:$C$6)*2");
    // 数式の参照に重ねると、表の枠を強調する。
    let (width, _) = s.size();
    let strong =
        |s: &mut Screen| s.with(|root, cx| root.formula_input.read(cx).hovered().is_some());
    let mut seen = false;
    for step in 0..40 {
        s.hover(EDGE * 2. + RAIL + 110. + step as f32 * 5., HEADER + 19.);
        seen |= strong(s);
    }
    assert!(seen);
    s.hover(width / 2., 400.);
    assert!(!strong(s));
    s.keys("enter");
    assert_eq!(s.text(5, 5), "=SUM($C$3:$C$6)*2");
}

fn region_and_own_cell(s: &mut Screen) {
    s.pick(NONE, 1, &["E6"]);
    s.keys("= s u m (");
    s.pick(NONE, 1, &["C2", "C6"]);
    let parts = s.with(|root, _| root.region_parts());
    assert_eq!(parts, ["件数", "5 行 × 1 列", "数値 4 個", "空 1 個"]);
    assert!(!s.with(|root, _| root.own_reference));
    s.pick(NONE, 1, &["B6", "E7"]);
    assert!(s.with(|root, _| root.own_reference));
    s.keys(")");
    assert!(s.with(|root, _| root.region_parts().is_empty() && root.own_reference));
    s.keys("escape");
    assert!(!s.with(|root, _| root.own_reference));
}

fn references_to_another_sheet(s: &mut Screen) {
    s.with(|root, _| {
        root.workspace.add_sheet().unwrap();
        root.workspace.switch_sheet(0).unwrap();
    });
    s.draw();
    let names: Vec<String> = s.with(|root, _| {
        root.workspace.doc().read_book(|b| b.sheet_names().map(str::to_owned).collect()).unwrap()
    });
    let show = |s: &mut Screen, index: usize| {
        let root = s.root.clone();
        s.window
            .update(&mut s.cx, |_, window, cx| {
                root.update(cx, |root, cx| root.show_sheet(index, window, cx));
            })
            .unwrap();
        s.draw();
    };
    s.pick(NONE, 1, &["F2"]);
    s.keys("= 1 +");
    show(s, 1);
    assert_eq!(s.typed(), "=1+");
    s.pick(NONE, 1, &["B2", "B3"]);
    assert_eq!(s.typed(), format!("=1+{}!B2:B3", names[1]));
    s.keys("down");
    assert_eq!(s.typed(), format!("=1+{}!B3", names[1]));
    s.keys("+");
    show(s, 0);
    s.pick(NONE, 1, &["B2"]);
    show(s, 1);
    s.keys("enter");
    // 確定すると、元のシートへ戻る。
    assert_eq!(s.with(|root, _| root.workspace.doc().active_sheet), 0);
    assert_eq!(s.text(2, 6), format!("=1+{}!B3+B2", names[1]));
    assert_eq!(s.cell(), Pos::new(3, 6));
    // 参照が入らない所で押しても、元のシートへ戻る。
    s.keys("= 2");
    show(s, 1);
    s.pick(NONE, 1, &["A1"]);
    assert_eq!((s.text(3, 6).as_str(), s.cell()), ("=2", Pos::new(3, 6)));
}

/// R2：入れ子の数式を縦に広げて、見て、直せる。
#[test]
fn nested_formulas_unfold_on_the_screen() {
    for width in [820., 1280.] {
        on_screen_waiting(width, 800., async move |s: &mut Screen| {
            fill_sample(s);
            nested_formula_is_unfolded(s).await;
            rows_can_be_edited(s).await;
            heights_of_the_field(s);
        });
    }
}

const NESTED: &str = "=IF(SUM(B2:B6)>10000,IF(COUNT(C2:C6)=5,\"達成\",\"入力不足\"),IF(SUM(B2:B6)>5000,\"あと少し\",\"未達\"))";

fn put(s: &mut Screen, at: Pos, text: &str) {
    s.with(|root, cx| {
        root.workspace.select_cell(at, false);
        root.workspace.on_input_changed(text.to_owned(), false, false);
        root.workspace.commit_edit().unwrap();
        cx.notify();
    });
    s.draw();
}

fn rows(s: &mut Screen) -> Vec<(usize, String, String, bool)> {
    s.with(|root, cx| root.formula.rows(root.formula_input.read(cx).text()))
}

async fn nested_formula_is_unfolded(s: &mut Screen) {
    let (width, _) = s.size();
    put(s, Pos::new(2, 4), NESTED);
    s.pick(NONE, 1, &["D3"]);
    s.keys("up");
    // 右端のボタンで広げる。
    s.click(width - EDGE - 19., HEADER + 19.);
    assert!(s.with(|root, _| root.settings.formula_open));
    s.until("値を求める", |root| root.formula.is_told()).await;
    let found = rows(s);
    let shown: Vec<_> = found.iter().map(|(depth, text, _, _)| (*depth, text.as_str())).collect();
    assert_eq!(
        shown,
        [
            (0, "=IF("),
            (1, "SUM(B2:B6)>10000,"),
            (1, "IF("),
            (2, "COUNT(C2:C6)=5,"),
            (2, "\"達成\","),
            (2, "\"入力不足\""),
            (1, "),"),
            (1, "IF("),
            (2, "SUM(B2:B6)>5000,"),
            (2, "\"あと少し\","),
            (2, "\"未達\""),
            (1, ")"),
            (0, ")"),
        ]
    );
    assert_eq!(found[1].2, "12200 > 10000 → はい");
    assert_eq!(found[3].2, "4 = 5 → いいえ");
    assert_eq!(found[5].2, "使われた値");
    let faded: Vec<_> = found.iter().map(|row| row.3).collect();
    let mut wanted = [false; 13];
    wanted[4] = true;
    wanted[7..12].fill(true);
    assert_eq!(faded, wanted);
}

async fn rows_can_be_edited(s: &mut Screen) {
    // 広げて閉じただけ、広げて確定しただけでは、文字は変わらない。
    s.keys("ctrl-shift-u ctrl-shift-u");
    assert_eq!(s.text(2, 4), NESTED);
    let row = |s: &mut Screen, line: usize| {
        let (width, _) = s.size();
        let names = if width < 700. { 0. } else { 96. };
        (EDGE * 2. + RAIL + 8. + names + 50., HEADER + 38. + 6. + line as f32 * 24. + 12.)
    };
    let at = row(s, 3);
    s.click(at.0, at.1);
    assert!(s.with(|root, _| in_formula_bar(root)));
    let line = |s: &mut Screen| {
        let window = s.window;
        window
            .update(&mut s.cx, |_, window, cx| {
                s.root.read(cx).formula_input.read(cx).caret_line(window)
            })
            .unwrap()
    };
    assert_eq!(line(s), 3);
    s.keys("end");
    assert_eq!(line(s), 3);
    // 行の終わりは「,」の後ろなので、Ctrl と上下で行を移る。
    s.keys("ctrl-down");
    assert_eq!(line(s), 4);
    s.keys("ctrl-up ctrl-up");
    assert_eq!(line(s), 2);
    s.click(at.0, at.1);
    s.keys("up");
    assert_eq!(line(s), 2);
    s.keys("down down");
    assert_eq!(line(s), 4);
    s.keys("enter");
    assert_eq!((s.text(2, 4).as_str(), s.cell()), (NESTED, Pos::new(3, 4)));

    // 行の途中を直し、続きの行に引数を足す。
    s.keys("up");
    s.click(at.0, at.1);
    // 「=5」の 5 の後ろへ動かしてから直す。
    for _ in 0..12 {
        s.keys("right");
    }
    s.keys("backspace 4");
    let changed = NESTED.replace("=5,", "=4,");
    assert_eq!(s.typed(), changed);
    s.until("値を求め直す", |root| root.formula.is_told()).await;
    let found = rows(s);
    assert_eq!((found[3].2.as_str(), found[4].3, found[5].3), ("4 = 4 → はい", false, true));
    // 元からある改行は残る。
    s.keys("alt-enter enter");
    assert_eq!(s.text(2, 4), changed.replace("=4,", "=4\n,"));
    s.keys("up");
    s.click(at.0, at.1);
    s.keys("9 escape");
    assert_eq!(s.text(2, 4), changed.replace("=4,", "=4\n,"));
    // 途中の数式でも、行を分ける。
    s.pick(NONE, 1, &["E8"]);
    s.keys("= i f ( s u m ( left ) > 1 , i f (");
    assert_eq!(rows(s).len(), 3);
    s.keys("escape escape");
}

fn heights_of_the_field(s: &mut Screen) {
    let height = |s: &mut Screen| s.with(|root, _| root.settings.formula_height);
    s.pick(NONE, 1, &["D2"]);
    assert_eq!(height(s), None);
    let bottom = |s: &mut Screen| s.edges("A1")[0].1 - 24. - 6.;
    let (x, y) = (400., bottom(s) - 1.);
    s.mouse(MouseButton::Left, NONE, 1, &[(x, y), (x, y - 30.), (x, y - 100.)]);
    let set = height(s).expect("高さが変わらない");
    let moved = y - (bottom(s) - 1.);
    assert!((98. ..=102.).contains(&moved), "{moved} {set}");
    let y = bottom(s) - 1.;
    s.mouse(MouseButton::Left, NONE, 2, &[(x, y)]);
    assert_eq!(height(s), None);
    // 数式でない文章は、折り返して見せる。
    put(s, Pos::new(9, 1), &"長い文章。".repeat(60));
    s.draw();
    assert!(rows(s).len() > 3);
    s.keys("ctrl-shift-u");
    assert!(!s.with(|root, _| root.settings.formula_open));
    s.keys("ctrl-shift-u ctrl-shift-u");
}

/// 最小の窓と広い窓の両方で、すべての操作盤を描き、機能の列と表に届く。
#[test]
fn narrow_and_wide_windows_reach_everything() {
    for (width, height) in [(820., 480.), (1920., 1000.)] {
        on_screen(width, height, move |s| {
            every_section_draws(s);
            s.press(Section::Text);
            // 操作盤を開いていても、表の左上のセルを押せる。
            s.click(EDGE * 3. + RAIL + PANEL + 60. + 60., HEADER + 38. + 6. + 24. + 12.);
            s.keys("8 enter");
            assert_eq!(s.text(1, 1), "8");
            s.press(Section::Settings);
            assert_eq!(s.section().0, Some(Section::Settings));
        });
    }
}

/// N8：打っている間の左右は、文字の中を動く。
fn arrows_move_inside_the_text(s: &mut Screen) {
    s.keys("a c left b");
    assert!(s.with(|root, _| root.workspace.is_editing()));
    assert_eq!(s.cell(), Pos::new(1, 1));
    // 端まで行っても、隣のセルへは移らない。
    s.keys("left left left left right right right right right");
    assert_eq!(s.cell(), Pos::new(1, 1));
    assert!(s.with(|root, _| root.workspace.is_editing()));
    s.keys("enter");
    assert_eq!(s.text(1, 1), "abc");
    assert_eq!(s.cell(), Pos::new(2, 1));

    s.keys("d tab");
    assert_eq!((s.text(2, 1).as_str(), s.cell()), ("d", Pos::new(2, 2)));
    s.keys("shift-tab");
    // 打っていないときの矢印は、これまでどおりセルを移る。
    s.keys("right left up");
    assert_eq!(s.cell(), Pos::new(1, 1));
}

/// N8：上下は、1行なら確定して隣のセルへ移る。F2 で直しているときも同じ。
fn up_and_down_commit_one_line(s: &mut Screen) {
    s.keys("right 1 2 down");
    assert_eq!((s.text(1, 2).as_str(), s.cell()), ("12", Pos::new(2, 2)));
    s.keys("3 up");
    assert_eq!((s.text(2, 2).as_str(), s.cell()), ("3", Pos::new(1, 2)));
    s.keys("f2 left 9 down");
    assert_eq!((s.text(1, 2).as_str(), s.cell()), ("192", Pos::new(2, 2)));
    // 誤った数式は確定せず、打った文字を残す。
    s.keys("= 1 + ) down");
    assert_eq!(s.cell(), Pos::new(2, 2));
    assert!(s.with(|root, _| root.workspace.is_editing()));
    s.keys("escape");
    assert_eq!(s.text(2, 2), "3");
    // 候補を出している間は、上下で候補を選ぶ。
    s.keys("= s u");
    assert!(s.with(|root, _| root.workspace.suggest.is_some()));
    s.keys("down");
    assert_eq!(s.with(|root, _| root.workspace.suggest.as_ref().unwrap().selected), 1);
    assert_eq!(s.cell(), Pos::new(2, 2));
    s.keys("escape escape");
    assert!(!s.with(|root, _| root.workspace.is_editing()));
    s.keys("up");
}

fn keys_in_the_formula_bar(s: &mut Screen) {
    let (width, _) = s.size();
    s.click(width / 2., HEADER + 19.);
    assert!(s.with(|root, _| root.workspace.is_editing()));
    s.keys("end 5 left left down");
    assert_eq!((s.text(1, 2).as_str(), s.cell()), ("1925", Pos::new(2, 2)));
    s.keys("4 enter up up");
    assert_eq!(s.cell(), Pos::new(1, 2));
}

/// N10：押すと開き、もう一度押すと閉じる。ほかの機能を押すと入れ替わる。
fn rail_opens_and_closes_panels(s: &mut Screen) {
    assert_eq!(s.section(), (None, None));
    for section in Section::ALL {
        s.press(section);
        assert_eq!(s.section().0, Some(section));
        // 操作盤を開いても、キーは表に届く。
        s.keys("right left");
        assert_eq!(s.cell(), Pos::new(1, 2));
    }
    s.press(Section::Settings);
    assert_eq!(s.section(), (None, None));
    // 打っている途中に押したら、確定してから開く。
    s.keys("7");
    s.press(Section::Text);
    assert_eq!((s.text(1, 2).as_str(), s.section().0), ("7", Some(Section::Text)));
    s.press(Section::Text);
}

fn shortcuts_open_their_section(s: &mut Screen) {
    s.keys("ctrl-1");
    assert_eq!(s.section(), (Some(Section::Text), None));
    s.keys("ctrl-1");
    assert_eq!(s.section(), (None, None));
    s.keys("ctrl-f");
    assert_eq!(s.section(), (Some(Section::Table), Some(SidePanel::FindReplace)));
    s.keys("d enter");
    assert_eq!(s.cell(), Pos::new(2, 1));
    // Esc で検索だけを閉じ、入力先を表へ戻す。
    s.keys("escape up right");
    assert_eq!(s.section(), (Some(Section::Table), None));
    assert_eq!(s.cell(), Pos::new(1, 2));
    s.command(CommandId::OpenValidation);
    assert_eq!(s.section(), (Some(Section::Rules), Some(SidePanel::Validation)));
    // ほかの機能を開いたら、前の細かい設定は閉じる。
    s.press(Section::Number);
    assert_eq!(s.section(), (Some(Section::Number), None));
}

fn folding_keeps_other_groups(s: &mut Screen) {
    s.press(Section::Text);
    let open = |s: &mut Screen, group: Group| {
        s.with(|root, _| group.is_open(&root.settings.folded, root.workspace.side_panel))
    };
    assert!(open(s, Group::Font) && !open(s, Group::Border));
    // 一番上の見出しを押す。
    let (x, y) = (EDGE * 2. + RAIL + PANEL / 2., HEADER + 6. + 17.);
    s.click(x, y);
    assert!(!open(s, Group::Font) && open(s, Group::Colors));
    s.click(x, y);
    assert!(open(s, Group::Font));
    s.press(Section::Text);
}

/// すべての見出しを開いた状態で、すべての操作盤を描く。
fn every_section_draws(s: &mut Screen) {
    let folded = s.with(|root, _| std::mem::take(&mut root.settings.folded));
    for section in Section::ALL {
        s.press(section);
        assert_eq!(s.section().0, Some(section));
    }
    s.press(Section::Settings);
    for id in [
        CommandId::OpenSort,
        CommandId::ToggleFilter,
        CommandId::OpenFind,
        CommandId::OpenReplace,
        CommandId::OpenConditions,
        CommandId::OpenValidation,
        CommandId::ChartColumn,
    ] {
        s.command(id);
        s.keys("escape");
    }
    let done = s.with(|root, _| root.workspace.quick_sort(sort::Order::Ascending));
    assert!(done.is_ok());
    s.with(|root, _| root.settings.folded = folded);
    s.draw();
}

fn sheets_can_be_changed_below_the_table(s: &mut Screen) {
    s.with(|root, cx| {
        root.settings.section = None;
        root.workspace.side_panel = None;
        cx.notify();
    });
    s.draw();
    let (_, height) = s.size();
    // 下端は、集計の帯 30、すき間 6、シートの一覧 30。
    let y = height - EDGE - 30. - 6. - 15.;
    let count = |s: &mut Screen| s.with(|root, _| root.workspace.doc().sheets.len());
    s.command(CommandId::AddSheet);
    assert_eq!(count(s), 2);
    assert_eq!(s.with(|root, _| root.workspace.doc().active_sheet), 1);
    let first = EDGE * 2. + RAIL + 14.;
    // 選んでいないシートも、右クリックでメニューが出る。
    s.click_with(MouseButton::Right, first, y);
    assert_eq!(s.with(|root, _| root.workspace.doc().active_sheet), 0);
    assert_eq!(s.with(|root, _| root.sheet_menu.map(|menu| menu.0)), Some(0));
    s.keys("escape");
    s.with(|root, _| root.sheet_menu = None);
    s.command(CommandId::AddSheet);
    s.click(first, y);
    assert_eq!(s.with(|root, _| root.workspace.doc().active_sheet), 0);
    // 打っている途中に今のシートを押しても、内容は消えない。
    let before = s.cell();
    s.keys("5 6");
    s.click(first, y);
    s.keys("7 enter");
    assert_eq!(s.text(before.row, before.column), "567");
}

/// 打っている途中に細かい設定を閉じたら、確定してから表へ戻る。
fn closing_a_panel_keeps_typed_text(s: &mut Screen) {
    s.keys("ctrl-f escape");
    s.press(Section::Table);
    s.command(CommandId::OpenFind);
    let at = s.cell();
    let window = s.window;
    let root = s.root.clone();
    window
        .update(&mut s.cx, |_, window, cx| {
            root.update(cx, |root, cx| window.focus(&root.grid_focus, cx));
        })
        .unwrap();
    s.draw();
    s.keys("8 9");
    assert!(s.with(|root, _| root.workspace.is_editing()));
    window
        .update(&mut s.cx, |_, window, cx| {
            root.update(cx, |root, cx| root.toggle_group(Group::Find, window, cx));
        })
        .unwrap();
    s.draw();
    assert!(!s.with(|root, _| root.workspace.is_editing()));
    assert_eq!((s.text(at.row, at.column).as_str(), s.section().1), ("89", None));
}

fn panels_follow_the_sheet(s: &mut Screen) {
    s.press(Section::Rules);
    assert_eq!(s.section().1, Some(SidePanel::Conditions));
    s.with(|root, _| root.workspace.switch_sheet(1).unwrap());
    s.draw();
    // 移った先のシートの規則を出す。
    assert_eq!(s.section(), (Some(Section::Rules), Some(SidePanel::Conditions)));
    assert_eq!(s.with(|root, _| root.workspace.condition_panel.as_ref().unwrap().sheet), 1);
    s.command(CommandId::OpenSort);
    s.with(|root, _| root.workspace.switch_sheet(0).unwrap());
    s.draw();
    // 並べ替えの範囲は前のシートのものなので、残さない。
    assert_eq!(s.section(), (Some(Section::Table), None));
}

fn in_formula_bar(root: &Root) -> bool {
    root.workspace.editing.as_ref().is_some_and(|edit| edit.origin == EditOrigin::FormulaBar)
}

fn cell_text(s: &mut Screen) -> String {
    s.with(|root, cx| root.cell_input.read(cx).text().to_owned())
}

fn row_height(s: &mut Screen, row: u32) -> f32 {
    s.with(|root, _| root.workspace.doc().sheet_view().sizes.row_height(row))
}

/// N4・N8：セルの中で改行し、上下で行の間を動く。行の高さは中身に合う。
fn lines_in_a_cell(s: &mut Screen) {
    s.command(CommandId::AddSheet);
    s.keys("a b alt-enter c d");
    assert_eq!(cell_text(s), "ab\ncd");
    s.keys("up x down y");
    assert_eq!(cell_text(s), "abx\ncdy");
    assert_eq!(s.cell(), Pos::new(1, 1));
    s.keys("home z enter");
    assert_eq!((s.text(1, 1).as_str(), s.cell()), ("abx\nzcdy", Pos::new(2, 1)));
    s.draw();
    let tall = row_height(s, 1);
    assert!(tall > row_height(s, 2) + 10., "{tall}");
    let wrapped = |s: &mut Screen| {
        s.with(|root, _| {
            let doc = root.workspace.doc();
            doc.read_book(|b| b.style(doc.active_sheet).get(Pos::new(1, 1)).wrap).unwrap()
        })
    };
    assert!(wrapped(s));
    // 文字・折り返し・高さは、1回で戻る。
    s.keys("ctrl-z");
    assert_eq!(s.text(1, 1), "");
    assert!(!wrapped(s));
    assert_eq!(row_height(s, 1), row_height(s, 2));
    s.keys("ctrl-y");
    assert_eq!((s.text(1, 1).as_str(), row_height(s, 1)), ("abx\nzcdy", tall));
    // 列を狭めると折り返しが増え、行が高くなる。
    s.with(|root, cx| {
        root.workspace.doc_mut().sheet_view_mut().sizes.set_col_width(1, 24.);
        root.workspace.commit_sizes(rust_crisp_sheet_core::Axis::Columns).unwrap();
        cx.notify();
    });
    s.draw();
    assert!(row_height(s, 1) > tall);
    // 手で決めた高さは変えない。
    s.with(|root, cx| {
        root.workspace.doc_mut().sheet_view_mut().sizes.set_row_height(1, 30.);
        root.workspace.commit_sizes(rust_crisp_sheet_core::Axis::Rows).unwrap();
        cx.notify();
    });
    s.draw();
    s.keys("up f2 alt-enter e enter");
    assert_eq!(s.text(1, 1), "abx\nzcdy\ne");
    assert_eq!(row_height(s, 1), 30.);
}

/// N4：広い文章欄。Enter は改行、Ctrl+Enter で確定、Esc で取り消し。
fn wide_field(s: &mut Screen) {
    s.keys("ctrl-home down down ctrl-e");
    assert!(s.with(|root, _| root.workspace.writing));
    let at = s.cell();
    s.keys("a enter b tab enter");
    assert_eq!((cell_text(s).as_str(), s.cell()), ("a\nb\n", at));
    // 欄の中を押しても、確定しない。
    let (width, height) = s.size();
    s.click(width / 2., height / 2.);
    assert!(s.with(|root, _| root.workspace.writing && root.workspace.is_editing()));
    s.keys("ctrl-end c ctrl-enter");
    assert!(!s.with(|root, _| root.workspace.writing));
    assert_eq!((s.text(at.row, at.column).as_str(), s.cell()), ("a\nb\nc", at));
    s.keys("ctrl-e d escape");
    assert!(!s.with(|root, _| root.workspace.writing || root.workspace.is_editing()));
    assert_eq!(s.text(at.row, at.column), "a\nb\nc");
    // 数式バーの入力でも改行できる。
    s.keys("down");
    let at = s.cell();
    s.click(width * 0.75, HEADER + 19.);
    assert!(s.with(|root, _| in_formula_bar(root)));
    s.keys("1 alt-enter 2 enter");
    assert_eq!(s.text(at.row, at.column), "1\n2");
}

/// 改行のない長い文でも、カーソルのある行まで動く。
fn long_text_scrolls(s: &mut Screen) {
    s.keys("down ctrl-e");
    let input = s.with(|root, _| root.cell_input.clone());
    s.window
        .update(&mut s.cx, |_, window, cx| {
            input.update(cx, |input, cx| {
                input.set_text(&"長い文章です。".repeat(900), window, cx);
            });
        })
        .unwrap();
    s.draw();
    s.keys("a");
    s.draw();
    let shown = |s: &mut Screen| {
        s.with(|root, _| {
            let (at, size) = (root.writing_scroll.offset().y, root.writing_scroll.bounds().size);
            (-at.as_f32(), size.height.as_f32())
        })
    };
    let (top, height) = shown(s);
    let lines = s.with(|root, cx| root.cell_input.read(cx).line_count()) as f32;
    assert!(lines * 24. > height * 1.5, "{lines} {height}");
    assert!((top + height - lines * 24.).abs() < 25., "{top} {height} {lines}");
    s.keys("ctrl-home");
    s.draw();
    assert_eq!(shown(s).0, 0.);
    s.keys("escape");
}

/// 結合したセルのある行は縮めない。数式バーの上下は確定する。名前の変更中でも文章欄を開ける。
fn heights_are_kept(s: &mut Screen) {
    s.command(CommandId::AddSheet);
    s.with(|root, _| {
        let doc = root.workspace.doc_mut();
        let sheet = doc.active_sheet;
        doc.write_book(|book| {
            let wrap =
                rust_crisp_sheet_core::style::StylePatch { wrap: Some(true), ..Default::default() };
            let area = |text| rust_crisp_sheet_core::Area::parse(text).unwrap();
            book.apply_style(sheet, area("A1:C1"), &wrap).unwrap();
            book.merge_cells(sheet, area("A1:B1")).unwrap();
            let mut sizes = book.sizes(sheet).clone();
            sizes.load_row(1, 90., false);
            book.set_sizes(sheet, "高さ", sizes).unwrap();
        });
    });
    s.draw();
    s.keys("ctrl-home a enter");
    s.draw();
    assert_eq!(row_height(s, 1), 90.);
    let (width, _) = s.size();
    s.keys("down");
    let at = s.cell();
    s.click(width * 0.75, HEADER + 19.);
    assert!(s.with(|root, _| in_formula_bar(root)));
    s.keys("1 alt-enter 2 down");
    assert_eq!(s.text(at.row, at.column), "1\n2");
    assert_eq!(s.cell(), Pos::new(at.row + 1, at.column));
    s.with(|root, cx| {
        root.renaming_sheet = Some(root.workspace.doc().active_sheet);
        cx.notify();
    });
    s.keys("ctrl-e");
    assert!(s.with(|root, _| root.workspace.writing && root.renaming_sheet.is_none()));
    s.keys("escape");
}

/// N1・N2：推測した数式、矢印の有無による Enter、引数の案内、操作盤の「関数」。
#[test]
fn functions_and_suggestions_work_on_the_screen() {
    on_screen(1280., 800., |s| {
        // 列 A に項目と「合計」、列 B に数（B1:B3）を置き、B4 で SUM が推測される形を作る。
        s.with(|root, cx| {
            root.workspace
                .doc_mut()
                .write_book(|b| {
                    for (row, col, text) in [
                        (1, 1, "りんご"),
                        (1, 2, "10"),
                        (2, 1, "みかん"),
                        (2, 2, "20"),
                        (3, 1, "ぶどう"),
                        (3, 2, "30"),
                        (4, 1, "合計"),
                    ] {
                        b.type_text(0, Pos::new(row, col), text).unwrap();
                    }
                })
                .unwrap();
            root.workspace.select_cell(Pos::new(4, 2), false);
            cx.notify();
        });
        s.draw();

        let b4_value = |s: &mut Screen| {
            s.with(|root, _| {
                root.workspace.doc().read_book(|b| b.value(0, Pos::new(4, 2))).unwrap()
            })
        };

        // 「=」だけで推測が出て、Tab で確定せずに数式全体が入る。
        s.keys("=");
        let guessed = s.with(|root, _| {
            let suggest = root.workspace.suggest.as_ref().expect("推測が出る");
            assert!(suggest.guesses >= 1 && !suggest.picked);
            assert!(suggest.items[0].to_ascii_uppercase().starts_with("=SUM("));
            suggest.items[0].clone()
        });
        s.keys("tab");
        assert!(s.with(|root, _| root.workspace.is_editing()));
        assert!(s.with(|root, _| root.workspace.suggest.is_none()));
        assert_eq!(
            s.with(|root, _| root.workspace.editing.as_ref().unwrap().text.clone()),
            guessed
        );
        s.keys("enter");
        assert_eq!(s.cell(), Pos::new(5, 2));
        assert_eq!(b4_value(s), rust_crisp_sheet_core::Value::Number(60.));

        // 矢印なしの Enter は、候補が出ていても打った文字をそのまま確定して移動する。
        s.with(|root, cx| {
            root.workspace.select_cell(Pos::new(10, 5), false);
            cx.notify();
        });
        s.draw();
        s.keys("= s u");
        assert!(s.with(|root, _| {
            let suggest = root.workspace.suggest.as_ref().unwrap();
            !suggest.items.is_empty() && !suggest.picked
        }));
        s.keys("enter");
        assert!(!s.with(|root, _| root.workspace.is_editing()));
        assert!(s.text(10, 5).eq_ignore_ascii_case("=su"));
        assert_eq!(s.cell(), Pos::new(11, 5));

        // 矢印ありの Enter は候補を入れる。関数なら「名前(」で編集を続ける。
        s.keys("= s u down");
        let chosen = s.with(|root, _| {
            let suggest = root.workspace.suggest.as_ref().unwrap();
            assert!(suggest.picked && suggest.selected == 1);
            suggest.items[1].clone()
        });
        s.keys("enter");
        assert!(s.with(|root, _| root.workspace.is_editing()));
        assert_eq!(
            s.with(|root, _| root.workspace.editing.as_ref().unwrap().text.clone()),
            format!("={chosen}(")
        );
        s.keys("escape");

        // 推測の数式を矢印で選んで Enter を押すと、そのまま確定して移動する。
        s.with(|root, cx| {
            root.workspace.select_cell(Pos::new(4, 2), false);
            root.workspace.clear_selection().unwrap();
            cx.notify();
        });
        s.draw();
        s.keys("= down up enter");
        assert!(!s.with(|root, _| root.workspace.is_editing()));
        assert_eq!(s.cell(), Pos::new(5, 2));
        assert_eq!(b4_value(s), rust_crisp_sheet_core::Value::Number(60.));

        // 引数の案内が、いま打っている引数（文字列中の「,」を除外）を指す。数式バーでも働く。
        s.with(|root, cx| {
            root.workspace.select_cell(Pos::new(12, 5), false);
            cx.notify();
        });
        s.draw();
        s.keys("= s u m i f (");
        assert_eq!(
            s.with(|root, cx| root.active_argument_hint(cx).map(|(h, i)| (h.name, i))),
            Some(("SUMIF", Some(0)))
        );
        s.keys("a 1 : a 3 ,");
        assert_eq!(
            s.with(|root, cx| root.active_argument_hint(cx).map(|(h, i)| (h.name, i))),
            Some(("SUMIF", Some(1)))
        );
        s.keys("\" 1 , 2 \" ,");
        assert_eq!(
            s.with(|root, cx| root.active_argument_hint(cx).map(|(h, i)| (h.name, i))),
            Some(("SUMIF", Some(2)))
        );
        // 引数が空のままだと、左は参照を選ぶ。
        s.keys("1 left left left");
        assert_eq!(
            s.with(|root, cx| root.active_argument_hint(cx).map(|(h, i)| (h.name, i))),
            Some(("SUMIF", Some(1)))
        );
        s.keys("escape");

        let (width, _) = s.size();
        s.click(width / 2., HEADER + 19.);
        s.keys("= s u m i f ( a 1 ,");
        assert_eq!(
            s.with(|root, cx| root.active_argument_hint(cx).map(|(h, i)| (h.name, i))),
            Some(("SUMIF", Some(1)))
        );
        s.keys("escape");

        // 操作盤の「関数」から、関数と推測した数式を入れられる。
        s.with(|root, cx| {
            root.workspace.select_cell(Pos::new(13, 5), false);
            cx.notify();
        });
        s.draw();
        s.press(Section::Function);
        assert_eq!(s.section().0, Some(Section::Function));
        let (x, y) = (EDGE * 2. + RAIL + PANEL / 2., HEADER + 6. + 34. + 4. + 15.);
        s.click(x, y);
        let first = s.with(|root, _| {
            let text = root.workspace.editing.as_ref().expect("編集が始まる").text.clone();
            assert!(text.starts_with('=') && text.ends_with('('), "{text}");
            text
        });
        s.click(x, y);
        let nested = s.with(|root, _| root.workspace.editing.as_ref().unwrap().text.clone());
        assert_eq!(nested, format!("{first}{}", &first[1..]));
        s.keys("escape");

        // 「推測した数式」の見出しからも入れられる。
        s.with(|root, cx| {
            root.workspace.select_cell(Pos::new(4, 2), false);
            root.workspace.clear_selection().unwrap();
            cx.notify();
        });
        s.draw();
        s.click(x, y);
        assert!(s.with(|root, _| {
            root.workspace
                .editing
                .as_ref()
                .is_some_and(|e| e.text.to_ascii_uppercase().starts_with("=SUM("))
        }));
        s.keys("enter");
        assert_eq!(b4_value(s), rust_crisp_sheet_core::Value::Number(60.));
    });
}

/// N5・N7：保存の前に1回だけ確かめ、変更と版を残し、画面から戻す。
#[test]
fn history_and_versions_work_on_the_screen() {
    let folder = std::env::temp_dir().join(format!("te-screen-history-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("表.csv");
    std::fs::write(&path, "1,a\r\n2,b\r\n").unwrap();
    let file = path.clone();
    on_screen_waiting(1280., 800., async move |s: &mut Screen| {
        let root = s.root.clone();
        let (open, target) = (root.clone(), file.clone());
        s.window
            .update(&mut s.cx, |_, window, cx| {
                open.update(cx, |root, cx| root.open_path(target, window, cx));
            })
            .unwrap();
        s.until("開く", |root| root.workspace.doc().path.is_some()).await;

        // 初めての保存では確かめる。Esc なら、何も書かない。
        s.keys("7 enter ctrl-s");
        s.until("確認", |root| root.confirm_save.is_some()).await;
        s.keys("escape");
        assert!(s.with(|root, _| root.confirm_save.is_none()));
        assert_eq!(std::fs::read(&file).unwrap(), b"1,a\r\n2,b\r\n");
        s.keys("ctrl-s");
        s.until("確認", |root| root.confirm_save.is_some()).await;
        s.window
            .update(&mut s.cx, |_, window, cx| {
                root.update(cx, |root, cx| {
                    let save = root.confirm_save.clone().unwrap();
                    assert_eq!(save.question, crate::files::SaveQuestion::History);
                    root.accept_save(save, window, cx);
                });
            })
            .unwrap();
        s.until("保存", |root| !root.workspace.doc().is_dirty()).await;
        assert_eq!(std::fs::read(&file).unwrap(), b"7,a\r\n2,b\r\n");

        // 履歴を開く。一番上に、選んだセルの最後の変更が出る。
        s.keys("ctrl-home");
        s.press(Section::History);
        s.until("履歴", |root| root.history.counts() == Some((1, 2))).await;
        // 2回目の保存では、確かめない。保存した後に足した行の分も、場所を直して移る。
        s.with(|root, cx| {
            let doc = root.workspace.doc_mut();
            doc.write_book(|b| b.insert(0, rust_crisp_sheet_core::Axis::Rows, 1, 1))
                .unwrap()
                .unwrap();
            root.workspace.select_cell(Pos::new(5, 5), false);
            cx.notify();
        });
        s.draw();
        let step = |s: &mut Screen, run: fn(&mut Root, &mut Window, &mut gpui::Context<Root>)| {
            let root = s.root.clone();
            s.window
                .update(&mut s.cx, |_, window, cx| {
                    root.update(cx, |root, cx| run(root, window, cx))
                })
                .unwrap();
            s.draw();
        };
        step(s, |root, window, cx| root.revert_change(0, 0, window, cx));
        assert_eq!((s.cell(), s.text(2, 1).as_str()), (Pos::new(2, 1), "1"));
        s.keys("ctrl-z");
        assert_eq!(s.text(2, 1), "7");
        s.keys("ctrl-s");
        s.until("2回目の保存", |root| {
            !root.workspace.doc().is_dirty() && root.history.counts() == Some((2, 3))
        })
        .await;

        // はじめの版と比べ、戻す。ファイルは、保存するまで変わらない。
        s.with(|root, cx| root.history.pick_last(cx));
        step(s, |root, window, cx| root.use_version(VersionUse::WithNow, window, cx));
        s.until("比較", |root| root.history.found() == Some(1)).await;
        let saved = std::fs::read(&file).unwrap();
        step(s, |root, window, cx| root.use_version(VersionUse::Return, window, cx));
        s.until("戻す", |root| root.workspace.doc().is_dirty()).await;
        assert_eq!((s.text(1, 1).as_str(), s.text(2, 1).as_str()), ("1", "2"));
        assert_eq!(std::fs::read(&file).unwrap(), saved);
        s.until("読み直し", |root| root.history.counts().is_some()).await;
    });
    let _ = std::fs::remove_dir_all(&folder);
}

/// N4 と N1・N5：文章欄を開いたまま操作盤を替えても、打ちかけが残る。
fn writing_with_new_panels(s: &mut Screen) {
    s.command(CommandId::AddSheet);
    s.keys("ctrl-home ctrl-e a enter b");
    for section in [Section::Function, Section::History] {
        s.press(section);
        assert_eq!(s.section().0, Some(section));
        assert!(s.with(|root, _| root.workspace.writing || s_text(root) == "a\nb"), "{section:?}");
    }
    if s.with(|root, _| root.workspace.is_editing()) {
        s.keys("ctrl-enter");
    }
    assert_eq!(s.text(1, 1), "a\nb");
    // 複数行の数式でも、候補が出ていれば上下は候補を選ぶ。
    s.keys("down = alt-enter s u");
    assert!(s.with(|root, _| root.workspace.suggest.is_some()));
    s.keys("down");
    assert!(s.with(|root, _| root.workspace.is_editing()));
    s.keys("escape escape");
}

fn s_text(root: &Root) -> String {
    let doc = root.workspace.doc();
    doc.read_book(|b| cell_edit_text(b, doc.active_sheet, Pos::new(1, 1))).unwrap()
}

/// N7：ほかの人と同じ所を変えたら選び、ほかのアプリが開いていれば待つ。
#[test]
fn sharing_a_file_works_on_the_screen() {
    use std::os::windows::fs::OpenOptionsExt;

    use rust_crisp_sheet_io::merge::Pick;
    use rust_crisp_sheet_io::presence::Presence;
    use rust_crisp_sheet_io::side::Side;

    let folder = std::env::temp_dir().join(format!("te-screen-share-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("表.csv");
    std::fs::write(&path, "1,a\r\n2,b\r\n3,c\r\n").unwrap();
    crate::history::start(&path).unwrap();
    let file = path.clone();
    on_screen_waiting(1280., 800., async move |s: &mut Screen| {
        let root = s.root.clone();
        let (open, target) = (root.clone(), file.clone());
        s.window
            .update(&mut s.cx, |_, window, cx| {
                open.update(cx, |root, cx| root.open_path(target, window, cx));
            })
            .unwrap();
        s.until("開く", |root| root.workspace.doc().path.is_some()).await;
        let id = s.with(|root, _| root.workspace.doc().id);

        // ほかの人が開いていると分かる。
        let side = Side::find(&file).unwrap();
        let other = Presence::join(&side, "鈴木", "鈴木@PC2").unwrap();
        s.with(|root, cx| root.look_around(cx));
        s.until("開いている人", |root| root.sharing.names(id) == ["鈴木"]).await;
        s.press(Section::History);
        drop(other);

        // 相手が行を足し、同じセルも変えた。選ぶまで、保存しない。
        s.keys("ctrl-home 7 enter 8 enter");
        let theirs = "先頭,x\r\n1,a\r\n相手,b\r\n3,c\r\n";
        std::fs::write(&file, theirs).unwrap();
        s.keys("ctrl-s");
        s.until("食い違い", |root| root.confirm_save.is_some()).await;
        let answer = |s: &mut Screen, pick: Option<Pick>| {
            s.window
                .update(&mut s.cx, |_, window, cx| {
                    root.update(cx, |root, cx| {
                        if let Some(pick) = pick {
                            root.sharing.pick_all(pick);
                        }
                        let save = root.confirm_save.clone().unwrap();
                        root.accept_save(save, window, cx);
                    });
                })
                .unwrap();
        };
        // 選ばずに進めても、また聞く。
        answer(s, None);
        s.until("もう一度", |root| root.confirm_save.is_some() && root.file_job.is_none()).await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
        answer(s, Some(Pick::Theirs));
        s.until("統合", |root| !root.workspace.doc().is_dirty()).await;
        let merged = "先頭,x\r\n7,a\r\n相手,b\r\n3,c\r\n";
        assert_eq!(std::fs::read_to_string(&file).unwrap(), merged);
        // 選んでいたセルは、足された行の分だけ下がる。
        assert_eq!(s.cell(), Pos::new(4, 1));

        // ほかのアプリが開いている間は、変更を持ったまま待つ。
        s.keys("9 enter");
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
        s.keys("ctrl-s");
        s.until("待つ", |root| root.sharing.waiting.is_some()).await;
        assert!(s.with(|root, _| root.workspace.doc().is_dirty()));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), merged);
        drop(held);
        s.until("空いた", |root| root.sharing.waiting.as_ref().is_some_and(|w| w.free)).await;
        s.keys("ctrl-s");
        s.until("保存", |root| !root.workspace.doc().is_dirty()).await;
        assert!(s.with(|root, _| root.sharing.waiting.is_none()));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), merged.replace("3,c", "9,c"));
    });
    let _ = std::fs::remove_dir_all(&folder);
}

/// N9：マクロの流れ図・説明・コードが対応し、ファイルは変わらない。
#[test]
fn macros_are_shown_without_changing_the_file() {
    let sample = concat!(env!("CARGO_MANIFEST_DIR"), "/../macros/tests/data/sample.xlsm");
    let folder = std::env::temp_dir().join(format!("te-screen-macro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("見本.xlsm");
    std::fs::copy(sample, &path).unwrap();
    for width in [820., 1280.] {
        let file = path.clone();
        on_screen_waiting(width, 700., async move |s: &mut Screen| {
            s.press(Section::Macro);
            assert_eq!(s.section().0, Some(Section::Macro));
            s.until("マクロなし", |root| root.macros.procedures().is_none()).await;
            let root = s.root.clone();
            s.window
                .update(&mut s.cx, |_, window, cx| {
                    root.update(cx, |root, cx| root.open_path(file.clone(), window, cx));
                })
                .unwrap();
            s.until("読む", |root| root.macros.procedures() == Some(2)).await;
            assert_eq!(s.with(|root, _| root.macros.trouble().map(str::to_owned)), None);
            s.window
                .update(&mut s.cx, |_, window, cx| {
                    root.update(cx, |root, cx| root.open_macro((2, 0), window, cx));
                })
                .unwrap();
            s.draw();
            let count = s.with(|root, _| root.macros.nodes()).unwrap();
            assert!(count > 10);
            // 隠れている表には、打っても入らない。
            s.keys("5 enter delete ctrl-z");
            assert!(!s.with(|root, _| root.workspace.doc().is_dirty()));
            for node in 0..count {
                s.with(|root, cx| root.pick_node(node, cx));
                s.draw();
            }
            assert!(s.with(|root, _| root.macros.picked_lines()).is_some());
            s.keys("escape");
            assert!(!s.with(|root, _| root.is_macro_open()));
            s.keys("down 5 enter");
            assert!(s.with(|root, _| root.workspace.doc().is_dirty()));
        });
    }
    assert_eq!(std::fs::read(&path).unwrap(), std::fs::read(sample).unwrap());
    let _ = std::fs::remove_dir_all(&folder);
}

/// N9：選んだセルの数式を分解して見せる。
#[test]
fn formulas_are_broken_down_on_the_screen() {
    on_screen(1280., 800., |s| {
        s.keys("2 enter 3 enter = a 1 + a 2 enter ctrl-home");
        s.press(Section::Function);
        let count = |s: &mut Screen| {
            s.with(|root, _| root.breakdown.as_ref().map_or(0, |found| found.parts.len()))
        };
        assert_eq!(count(s), 0);
        s.keys("down down");
        assert_eq!((s.cell(), count(s)), (Pos::new(3, 1), 3));
    });
}

fn note_at(s: &mut Screen, at: &str) -> Option<String> {
    let at = Pos::parse(at).unwrap();
    s.with(|root, _| {
        let doc = root.workspace.doc();
        doc.read_book(|b| b.notes(doc.active_sheet).get(&at).map(|note| note.text.clone())).unwrap()
    })
}

#[test]
fn notes_are_written_shown_and_removed() {
    on_screen(1280., 800., |s| {
        s.pick(Modifiers::default(), 1, &["B2"]);
        s.keys("shift-f2 a enter b ctrl-enter");
        assert_eq!(note_at(s, "B2").as_deref(), Some("a\nb"));
        s.keys("down");
        assert_eq!(s.cell(), Pos::new(3, 2));
        // 重ねると中身が出て、離れると消える。
        let (x, y) = s.middle("B2");
        s.hover(x, y);
        assert_eq!(s.with(|root, _| root.notes.hover), Some(Pos::new(2, 2)));
        let (x, y) = s.middle("D9");
        s.hover(x, y);
        assert_eq!(s.with(|root, _| root.notes.hover), None);
        // 打っている間の Ctrl+Z は、表を変えない。もう一度の Shift+F2 では、打ったものが付く。
        s.pick(Modifiers::default(), 1, &["C2"]);
        s.keys("shift-f2 q ctrl-z ctrl-d shift-f2 escape");
        assert_eq!(note_at(s, "B2").as_deref(), Some("a\nb"));
        assert_eq!(note_at(s, "C2").as_deref(), Some("q"));
        // Esc では変えない。ほかのセルを押せば、打ったものが付く。
        s.pick(Modifiers::default(), 1, &["B2"]);
        s.keys("shift-f2 x escape");
        assert_eq!(note_at(s, "B2").as_deref(), Some("a\nb"));
        s.keys("shift-f2 x");
        s.pick(Modifiers::default(), 1, &["D9"]);
        assert_eq!(note_at(s, "B2").as_deref(), Some("a\nbx"));
        assert_eq!(s.cell(), Pos::new(9, 4));
        // 右クリックのメニュー。
        let (x, y) = s.middle("B2");
        s.click_with(MouseButton::Right, x, y);
        assert_eq!(s.cell(), Pos::new(2, 2));
        assert!(s.with(|root, _| root.notes.menu.is_some()));
        // 上から9番目が「コメントを消す」。
        s.click(x + 40., y + 5. + 32. * 8.5);
        assert!(s.with(|root, _| root.notes.menu.is_none()));
        assert_eq!(note_at(s, "B2"), None);
        s.keys("ctrl-z");
        assert_eq!(note_at(s, "B2").as_deref(), Some("a\nbx"));
        s.command(CommandId::ShowNotes);
        assert_eq!(s.section().0, Some(Section::Table));
    });
}

#[test]
fn names_are_added_used_and_changed_on_the_screen() {
    on_screen(1280., 800., |s| {
        let names = |s: &mut Screen| -> Vec<(String, String)> {
            s.with(|root, _| {
                let names = root.workspace.doc().read_book(|b| b.name_list()).unwrap();
                names.into_iter().map(|name| (name.name, name.refers)).collect()
            })
        };
        s.pick(Modifiers::default(), 1, &["A1"]);
        s.keys("1 enter 2 enter");
        s.pick(Modifiers::default(), 1, &["A1", "A2"]);
        // 番地の欄に、新しい名前を打つ。
        let left = s.with(|root, _| root.table_left());
        s.click(left + 40., HEADER + 18.);
        assert!(s.with(|root, _| root.notes.naming));
        s.keys("t o t enter");
        assert_eq!(names(s), [("tot".to_owned(), "Sheet1!$A$1:$A$2".to_owned())]);
        // ある名前なら、そこへ移る。
        s.pick(Modifiers::default(), 1, &["C5"]);
        s.click(left + 40., HEADER + 18.);
        s.keys("t o t enter");
        assert_eq!(s.with(|root, _| root.workspace.selection_area().to_string()), "A1:A2");
        // 数式の候補に出て、「(」なしで入る。
        s.pick(Modifiers::default(), 1, &["C1"]);
        s.keys("= t o");
        s.with(|root, _| {
            assert_eq!(root.workspace.suggest.as_ref().unwrap().items[0], "tot");
        });
        s.keys("tab");
        assert_eq!(s.typed(), "=tot");
        s.keys("home delete");
        s.keys("escape");
        s.with(|root, _| {
            let doc = root.workspace.doc_mut();
            doc.write_book(|b| b.type_text(0, Pos::new(1, 3), "=SUM(tot)").unwrap());
        });
        // 欄から名前を変えると、数式も変わる。
        let old = s.with(|root, _| root.workspace.doc().read_book(|b| b.name_list()).unwrap());
        let (window, root) = (s.window, s.root.clone());
        window
            .update(&mut s.cx, |_, window, cx| {
                root.update(cx, |root, cx| root.start_name(old.into_iter().next(), window, cx));
            })
            .unwrap();
        s.draw();
        s.keys("k i n enter");
        assert_eq!(names(s)[0].0, "kin");
        assert_eq!(s.text(1, 3), "=SUM(kin)");
        // 誤った名前は、理由を見せて欄に残す。
        s.command(CommandId::AddName);
        s.keys("a 1 enter");
        assert_eq!((names(s).len(), s.with(|root, _| root.notes.name.is_some())), (1, true));
        s.keys("escape");
        s.command(CommandId::ShowNames);
        s.draw();
    });
}

#[test]
fn tables_are_made_grown_and_changed_on_the_screen() {
    on_screen(1280., 800., |s| {
        s.pick(Modifiers::default(), 1, &["A1"]);
        s.keys("k enter a enter b enter");
        s.pick(Modifiers::default(), 1, &["B1"]);
        s.keys("n enter 1 enter 2 enter");
        let table = |s: &mut Screen| {
            s.with(|root, _| root.workspace.doc().read_book(|b| b.tables(0).first().cloned()))
                .unwrap()
        };
        s.pick(Modifiers::default(), 1, &["A2"]);
        s.keys("ctrl-t");
        let made = table(s).unwrap();
        assert_eq!((made.area.to_string().as_str(), made.header), ("A1:B3", true));
        assert_eq!(s.section().0, Some(Section::Table));
        // すぐ下に打つと広がり、1回で元に戻る。
        s.pick(Modifiers::default(), 1, &["B4"]);
        s.keys("5 enter");
        assert_eq!(table(s).unwrap().area.to_string(), "A1:B4");
        s.keys("ctrl-z");
        assert_eq!(table(s).unwrap().area.to_string(), "A1:B3");
        // 「表[列]」は番地になる。
        let name = table(s).unwrap().name;
        s.with(|root, _| {
            let doc = root.workspace.doc_mut();
            let done = doc.write_book(|b| {
                enter_text(b, 0, Pos::new(1, 4), &format!("=SUM({name}[n])"), false)
            });
            assert_eq!(done, Some(Ok(None)));
            assert_eq!(doc.read_book(|b| b.value(0, Pos::new(1, 4))), Some(Value::Number(3.)));
        });
        // フィルターはテーブルの範囲に付き、もう一度の Ctrl+T では設定を見せるだけ。
        s.pick(Modifiers::default(), 1, &["A2"]);
        s.keys("ctrl-shift-l ctrl-t");
        let filter = s.with(|root, _| {
            root.workspace.doc().read_book(|b| b.filter(0).map(|f| f.area().to_string()))
        });
        assert_eq!(filter, Some(Some("A1:B3".to_owned())));
        // 名前を変える。
        s.with(|root, _| {
            let doc = root.workspace.doc_mut();
            let id = doc.read_book(|b| b.tables(0)[0].id).unwrap();
            doc.write_book(|b| b.set_table_totals(0, id, true)).unwrap().unwrap();
        });
        assert_eq!(table(s).unwrap().area.to_string(), "A1:B4");
    });
}

/// 書式・結合・グラフのある表を、印刷の画面で見せて、PDF にする。
#[test]
fn printing_shows_and_makes_a_pdf() {
    on_screen_waiting(1100., 760., async |s: &mut Screen| {
        s.with(|root, _| {
            root.workspace.change_book(|book| {
                sample_to_print(book);
                Ok(())
            })
        })
        .unwrap();
        s.command(CommandId::Print);
        s.until("プリンターを調べる", |root| {
            root.print.as_ref().is_some_and(|p| p.is_ready())
        })
        .await;
        s.draw();
        let shown = |s: &mut Screen| {
            s.with(|root, _| root.print.as_ref().map(|view| (view.pages(), view.marks())))
        };
        let (pages, marks) = shown(s).expect("印刷の画面が開かない");
        assert!(pages >= 2, "{pages}ページ");
        assert!(marks > 100, "見本に描いたもの: {marks}");
        s.keys("pagedown");
        assert!(shown(s).unwrap().1 > 20);

        let has_pdf = crate::printer::printers().is_ok_and(|found| found.pdf);
        if has_pdf {
            let folder = std::env::var_os("TE_PDF").map(std::path::PathBuf::from);
            let folder = folder.unwrap_or_else(|| {
                std::env::temp_dir().join(format!("te-print-{}", std::process::id()))
            });
            std::fs::create_dir_all(&folder).unwrap();
            let path = folder.join("印刷.pdf");
            let (root, target) = (s.root.clone(), path.clone());
            s.window
                .update(&mut s.cx, |_, window, cx| {
                    root.update(cx, |root, cx| {
                        let printer = crate::printer::PDF_PRINTER.to_owned();
                        root.run_print(printer, Some(target), window, cx);
                    });
                })
                .unwrap();
            s.until("PDF を作る", |root| root.print.as_ref().is_none_or(|p| !p.is_printing()))
                .await;
            let trouble =
                s.with(|root, _| root.print.as_ref().and_then(|p| p.trouble().map(str::to_owned)));
            assert_eq!(trouble, None);
            let bytes = std::fs::read(&path).unwrap();
            assert!(bytes.starts_with(b"%PDF"));
            if std::env::var_os("TE_PDF").is_none() {
                std::fs::remove_dir_all(folder).unwrap();
            }
        } else {
            s.keys("escape");
        }
        assert!(s.with(|root, _| root.print.is_none()));
    });
}

fn sample_to_print(book: &mut rust_crisp_sheet_core::Book) {
    use rust_crisp_sheet_core::chart::ChartKind;
    use rust_crisp_sheet_core::print::{PAGE_NUMBERS, PrintSetup};
    use rust_crisp_sheet_core::style::{Border, BorderKind, Color, StylePatch};
    let mut inputs = vec![(Pos::new(1, 1), "2026年度 売上の一覧（部門ごと）".to_owned())];
    for (i, name) in ["日付", "部門", "担当", "数量", "金額", "備考"].iter().enumerate()
    {
        inputs.push((Pos::new(3, i as u32 + 1), (*name).to_owned()));
    }
    for row in 4..=80 {
        let text = [
            format!("2026/{}/{}", row % 12 + 1, row % 28 + 1),
            ["営業", "開発", "総務"][row as usize % 3].to_owned(),
            format!("担当{row}"),
            (row * 7 % 90).to_string(),
            format!("{}.5", row * 12_345),
            if row % 9 == 0 {
                "長い備考は、となりの空いた列へはみ出します"
            } else {
                ""
            }
            .to_owned(),
        ];
        let cells = text.into_iter().enumerate();
        inputs.extend(cells.map(|(i, text)| (Pos::new(row, i as u32 + 1), text)));
    }
    for (at, text) in inputs {
        enter_text(book, 0, at, &text, true).unwrap();
    }
    let area = |a, b, c, d| Area { first: Pos::new(a, b), last: Pos::new(c, d) };
    book.merge_cells(0, area(1, 1, 1, 6)).unwrap();
    let title = StylePatch { bold: Some(true), font_size: Some(16.), ..Default::default() };
    book.apply_style(0, area(1, 1, 1, 6), &title).unwrap();
    let line = Some(Border { kind: BorderKind::Thin, color: Some(Color::new(0x40, 0x40, 0x40)) });
    let lines = StylePatch {
        border_bottom: line,
        border_left: line,
        border_right: line,
        ..Default::default()
    };
    book.apply_style(0, area(4, 1, 20, 6), &lines).unwrap();
    let head = StylePatch {
        bold: Some(true),
        fill: Some(Some(Color::new(0x1F, 0x4E, 0x79))),
        text_color: Some(Some(Color::new(255, 255, 255))),
        ..Default::default()
    };
    book.apply_style(0, area(3, 1, 3, 6), &head).unwrap();
    let setup = PrintSetup {
        title_rows: Some((1, 3)),
        footer: PAGE_NUMBERS.to_owned(),
        header: "&L&A&R&D".to_owned(),
        gridlines: true,
        ..Default::default()
    };
    book.set_print(0, setup).unwrap();
    let data = area(3, 4, 12, 5);
    let mut chart =
        rust_crisp_sheet_core::chart::suggest(book, 0, data, ChartKind::Column(Default::default()));
    chart.placement.anchor = Pos::new(84, 1);
    book.add_chart(chart).unwrap();
    add_figures(book, 104);
}

/// `row` から下に、画像と、すべての種類の図形を置く。
fn add_figures(book: &mut rust_crisp_sheet_core::Book, row: u32) {
    use rust_crisp_sheet_core::figure::{Body, Picture, Shape, ShapeKind, placed};
    for (i, kind) in super::figures::SHAPES.into_iter().enumerate() {
        let mut shape = Shape::new(kind);
        if !kind.is_line() {
            shape.text = format!("{}の中の文字は、幅に合わせて折り返します", kind.name());
        }
        shape.flip.1 = kind == ShapeKind::Line;
        let at = Pos::new(row + i as u32 / 3 * 5, i as u32 % 3 * 2 + 1);
        book.add_figure(0, placed(at, 170., 84.), Body::Shape(shape)).unwrap();
    }
    // 半分透ける画像を、青い四角に重ねる。
    let picture = Picture::new(include_bytes!("sample.png").as_slice()).unwrap();
    book.add_figure(0, placed(Pos::new(row + 2, 2), 192., 128.), Body::Picture(picture)).unwrap();
}

/// 図形と画像を、マウスとキーで置き、動かし、直し、消す。
#[test]
fn figures_are_placed_moved_and_written() {
    use rust_crisp_sheet_core::figure::{Body, Figure, ShapeKind};
    on_screen_waiting(1100., 760., async |s: &mut Screen| {
        fn all(s: &mut Screen) -> Vec<Figure> {
            s.with(|root, _| root.workspace.doc().read_book(|b| b.figures(0).to_vec()).unwrap())
        }
        fn text(figure: &Figure) -> String {
            match &figure.body {
                Body::Shape(shape) => shape.text.clone(),
                Body::Picture(_) => "画像".to_owned(),
            }
        }
        s.pick(Modifiers::default(), 1, &["B3"]);
        s.command(CommandId::InsertShape(ShapeKind::Rect));
        assert_eq!(s.section().0, Some(Section::Chart));
        assert_eq!(all(s)[0].placement.anchor, Pos::new(3, 2));

        // つかんで動かす。離すまで、ブックは変わらない。
        let [(x, y), _] = s.edges("B3");
        let held = Modifiers::default();
        s.mouse(
            MouseButton::Left,
            held,
            1,
            &[(x + 80., y + 40.), (x + 100., y + 60.), (x + 180., y + 90.)],
        );
        let place = all(s)[0].placement;
        assert_eq!((place.width, place.height), (160., 80.));
        assert_ne!(place.anchor, Pos::new(3, 2));
        // 右下の角で、大きさを変える。
        let [(x, y), _] = s.edges("B3");
        let corner = (x + 100. + 160. - 2., y + 50. + 80. - 2.);
        s.mouse(
            MouseButton::Left,
            held,
            1,
            &[corner, (corner.0 + 20., corner.1 + 10.), (corner.0 + 40., corner.1 + 30.)],
        );
        let place = all(s)[0].placement;
        assert_eq!((place.width, place.height), (200., 110.));

        // 2回押して、文字を打つ。
        let middle = (x + 200., y + 100.);
        s.mouse(MouseButton::Left, held, 2, &[middle]);
        assert!(s.with(|root, _| root.figures.text.is_some()), "文字の欄が開かない");
        s.keys("a enter b");
        s.keys("ctrl-enter");
        assert_eq!(text(&all(s)[0]), "a\nb");
        assert!(s.with(|root, _| !root.workspace.is_editing() && root.figures.text.is_none()));
        // Esc ではやめ、欄の外を押すと入れる。
        s.mouse(MouseButton::Left, held, 2, &[middle]);
        s.keys("x escape");
        assert_eq!(text(&all(s)[0]), "a\nb");
        s.mouse(MouseButton::Left, held, 2, &[middle]);
        s.keys("c");
        let state = s.with(|root, cx| {
            let input = root.figure_input.read(cx);
            (root.figures.text.clone(), input.text().to_owned(), root.workspace.editing.is_some())
        });
        assert_eq!(state.1, "a\nbc", "{state:?}");
        s.pick(held, 1, &["B10"]);
        assert_eq!(text(&all(s)[0]), "a\nbc");
        assert_eq!(s.with(|root, _| root.workspace.selected_figure), None);

        // 画像。裏で読み終わると、選んだセルに置く。
        let path = std::env::temp_dir().join(format!("te-figure-{}.png", std::process::id()));
        std::fs::write(&path, include_bytes!("sample.png")).unwrap();
        let (root, file) = (s.root.clone(), path.clone());
        s.window
            .update(&mut s.cx, |_, window, cx| {
                root.update(cx, |root, cx| root.drop_picture(file, window, cx));
            })
            .unwrap();
        s.until("画像を入れる", |root| root.workspace.selected_figure.is_some()).await;
        let picture = all(s)[1].clone();
        assert_eq!((picture.placement.width, picture.placement.height), (96., 64.));
        let Body::Picture(own) = &picture.body else { panic!("画像でない") };
        for _ in 0..200 {
            if matches!(crate::imaging::find(own), Some(crate::imaging::Shown::Ready(_))) {
                break;
            }
            s.cx.background_executor().timer(Duration::from_millis(10)).await;
            s.draw();
        }
        let shown = crate::imaging::find(own);
        assert!(matches!(shown, Some(crate::imaging::Shown::Ready(_))), "画像を展開しない");
        std::fs::remove_file(path).unwrap();

        // Delete は図だけを消し、セルは消さない。元に戻せる。
        s.keys("delete");
        assert_eq!(all(s).len(), 1);
        s.keys("ctrl-z");
        assert_eq!(all(s).len(), 2);

        // クリップボードの画像。ほかの貼り付けの邪魔をしない形で、直接渡す。
        let image =
            gpui::Image::from_bytes(gpui::ImageFormat::Png, include_bytes!("sample.png").to_vec());
        let root = s.root.clone();
        let taken = s
            .window
            .update(&mut s.cx, |_, window, cx| {
                let item = gpui::ClipboardItem::new_image(&image);
                root.update(cx, |root, cx| root.paste_picture(&item, window, cx))
            })
            .unwrap();
        assert!(taken);
        s.until("画像を貼る", |root| {
            root.workspace.doc().read_book(|b| b.figures(0).len()) == Some(3)
        })
        .await;
        s.command(CommandId::InsertShape(ShapeKind::Arrow));
        s.keys("escape");
        assert_eq!(s.with(|root, _| root.workspace.selected_figure), None);
        // すべての種類を描く。
        s.with(|root, _| {
            root.workspace.change_book(|b| {
                add_figures(b, 4);
                Ok(())
            })
        })
        .unwrap();
        s.draw();
    });
}

/// 地域・品名・日付・売上の、小さな表。
fn sales(book: &mut rust_crisp_sheet_core::Book) -> Result<(), rust_crisp_sheet_core::EditError> {
    use rust_crisp_sheet_core::{Cell, Content};
    let text = |text: &str| Cell::from(Content::Text(text.to_owned()));
    let mut cells: Vec<(Pos, Cell)> = Vec::new();
    for (column, name) in (1..).zip(["地域", "品名", "日付", "売上"]) {
        cells.push((Pos::new(1, column), text(name)));
    }
    let lines = [
        ("東京", "りんご", 45_300., 100.),
        ("大阪", "みかん", 45_340., 200.),
        ("東京", "みかん", 45_700., 300.),
        ("大阪", "りんご", 45_710., 400.),
    ];
    for (row, (place, name, date, sales)) in (2..).zip(lines) {
        cells.push((Pos::new(row, 1), text(place)));
        cells.push((Pos::new(row, 2), text(name)));
        let date = Cell { content: Content::Number(date), format: Some("yyyy/m/d".into()) };
        cells.push((Pos::new(row, 3), date));
        cells.push((Pos::new(row, 4), Content::Number(sales).into()));
    }
    book.set_cells(0, "用意", cells)
}

#[test]
fn pivots_are_made_changed_and_refreshed() {
    use super::pivots::Slot;
    on_screen_waiting(1100., 760., async |s: &mut Screen| {
        fn known(root: &Root) -> bool {
            let now = root.workspace.doc().current_revision();
            root.pivots.known.as_ref().is_some_and(|(_, revision, _)| *revision == now)
        }
        s.with(|root, _| root.workspace.change_book(sales)).unwrap();
        s.pick(Modifiers::default(), 1, &["B3"]);
        s.command(CommandId::MakePivot);
        assert_eq!(
            s.with(|root, cx| root.pivot_source_input.read(cx).text().to_owned()),
            "Sheet1!A1:D5"
        );
        assert_eq!(s.with(|root, cx| root.pivot_place_input.read(cx).text().to_owned()), "F1");
        // Enter で作り、新しいシートの左上を選ぶ。
        s.window
            .update(&mut s.cx, |_, window, cx| {
                let input = s.root.read(cx).pivot_source_input.clone();
                window.focus(&gpui::Focusable::focus_handle(&input, cx), cx);
            })
            .unwrap();
        s.keys("enter");
        assert_eq!(s.with(|root, _| root.workspace.doc().active_sheet), 1);
        assert_eq!(
            (s.text(2, 1), s.text(2, 2), s.text(4, 2)),
            ("大阪".into(), "600".into(), "1000".into())
        );
        s.until("元の表を調べる", known).await;
        assert!(!s.with(|root, _| root.pivots.known.clone().unwrap().2.unwrap().is_stale));

        // 開いた見出しの中も描ける。項目を1つ外す。
        for open in [(Slot::Rows, 0), (Slot::Values, 0)] {
            s.with(|root, cx| {
                root.pivots.open = Some(open);
                cx.notify();
            });
            s.draw();
        }

        // 元の表を直してから戻ると、古いとわかる。Alt+F5 で新しくする。
        s.with(|root, _| {
            root.workspace.change_book(|book| book.type_text(0, Pos::new(2, 4), "1100"))
        })
        .unwrap();
        s.draw();
        s.until("古いとわかる", |root| {
            known(root) && root.pivots.known.clone().unwrap().2.unwrap().is_stale
        })
        .await;
        s.keys("alt-f5");
        assert_eq!(s.text(4, 2), "2000");
        s.keys("ctrl-z");
        assert_eq!(s.text(4, 2), "1000");
        s.keys("ctrl-z ctrl-z");
        // 作ったシートも、1回で戻る。
        assert_eq!(s.with(|root, _| root.workspace.doc().sheets.len()), 1);

        // 今のシートに置く。中身のある所には置けない。
        s.pick(Modifiers::default(), 1, &["A1"]);
        s.command(CommandId::MakePivot);
        let make = |s: &mut Screen, at: &'static str| {
            let root = s.root.clone();
            s.window
                .update(&mut s.cx, |_, window, cx| {
                    root.update(cx, |root, cx| {
                        root.pivots.making.as_mut().unwrap().1 = true;
                        root.pivot_place_input
                            .update(cx, |input, cx| input.set_text_silent(at, false, window, cx));
                        root.make_pivot(window, cx);
                    });
                })
                .unwrap();
            s.draw();
        };
        make(s, "D3");
        assert!(s.with(|root, _| root.pivots.making.is_some() && root.workspace.notice.is_some()));
        make(s, "F1");
        assert_eq!((s.cell(), s.text(4, 7)), (Pos::new(1, 6), "1000".into()));
        s.draw();
    });
}
