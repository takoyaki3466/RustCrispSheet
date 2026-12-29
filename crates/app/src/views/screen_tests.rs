//! 画面を通した操作テスト。見えない窓に本物の画面を作り、キーとマウスを GPUI の入口から渡す。
//! 窓はスレッドをまたげないので、1つのテストの中で順に確かめる。

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AsyncApp, Entity, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseUpEvent, PlatformInput, Window, point, px, size,
};
use table_editor_core::address::Pos;
use table_editor_core::sort;

use crate::grid::state::EditOrigin;

use super::{EDGE, HEADER, PANEL, RAIL, Root};
use crate::grid::commands::CommandId;
use crate::grid::document::cell_edit_text;
use crate::grid::m4::SidePanel;
use crate::grid::sections::{Group, Section};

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
        let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
        let down =
            MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
        let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
        for event in [PlatformInput::MouseDown(down), PlatformInput::MouseUp(up)] {
            self.window
                .update(&mut self.cx, |_, window, cx| window.dispatch_event(event, cx))
                .unwrap();
            self.draw();
        }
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

    fn section(&mut self) -> (Option<Section>, Option<SidePanel>) {
        self.with(|root, _| (root.settings.section, root.workspace.side_panel))
    }
}

/// 見えない窓を作って `run` を動かす。失敗は、呼び出し元へ伝える。
fn on_screen(width: f32, height: f32, run: impl FnOnce(&mut Screen) + Send + 'static) {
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
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let resize = |_, window: &mut Window, _: &mut App| {
                        window.resize(size(px(width), px(height)));
                    };
                    screen.window.update(&mut screen.cx, resize).unwrap();
                    screen.draw();
                    run(&mut screen);
                }));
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
    });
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
    s.keys("= 1 + down");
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
        root.workspace.commit_sizes(table_editor_core::Axis::Columns).unwrap();
        cx.notify();
    });
    s.draw();
    assert!(row_height(s, 1) > tall);
    // 手で決めた高さは変えない。
    s.with(|root, cx| {
        root.workspace.doc_mut().sheet_view_mut().sizes.set_row_height(1, 30.);
        root.workspace.commit_sizes(table_editor_core::Axis::Rows).unwrap();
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
                table_editor_core::style::StylePatch { wrap: Some(true), ..Default::default() };
            let area = |text| table_editor_core::Area::parse(text).unwrap();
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
