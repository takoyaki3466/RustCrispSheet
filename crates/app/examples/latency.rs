//! 操作の反応の速さを測る。見えない窓で本物の画面を動かし、入力を受けてから描く用意が終わるまでを数える。
//! 画面の装置へ送る時間は含まない（それも含めた値は `scripts/measure.py` で測る）。
//! `cargo run --profile speed --example latency -- <作業用のフォルダ>`

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    AnyWindowHandle, AsyncApp, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    PlatformInput, point, px,
};

/// 95% の操作が収まるべき時間。
const GOAL: f64 = 16.;
const ROWS: usize = 100_000;

struct Screen {
    window: AnyWindowHandle,
    cx: AsyncApp,
    times: Vec<f64>,
}

impl Screen {
    /// 入力を1つ渡し、描き終わるまでの時間を残す。
    async fn send(&mut self, events: Vec<PlatformInput>) {
        let start = Instant::now();
        for event in events {
            let _ = self.window.update(&mut self.cx, |_, window, cx| {
                window.dispatch_event(event, cx);
            });
        }
        self.finish(start).await;
    }

    async fn key(&mut self, key: &str) {
        let key = Keystroke::parse_with_os(key, gpui::OperatingSystem::Windows).unwrap();
        let start = Instant::now();
        let _ = self.window.update(&mut self.cx, |_, window, cx| {
            window.dispatch_keystroke(key, cx);
        });
        self.finish(start).await;
    }

    async fn finish(&mut self, start: Instant) {
        let _ = self.window.update(&mut self.cx, |_, window, cx| window.draw(cx).clear(cx));
        self.times.push(start.elapsed().as_secs_f64() * 1000.);
        // 裏の集計などが、次の操作の前に進めるようにする。
        self.cx.background_executor().timer(Duration::from_millis(2)).await;
    }

    async fn click(&mut self, x: f32, y: f32) {
        let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
        let button = MouseButton::Left;
        let down =
            MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
        let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
        self.send(vec![PlatformInput::MouseDown(down), PlatformInput::MouseUp(up)]).await;
    }

    fn report(&mut self, name: &str) -> bool {
        let mut times = std::mem::take(&mut self.times);
        times.sort_by(f64::total_cmp);
        let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize];
        let good = at(0.95) <= GOAL;
        println!(
            "{name}: {} 回、中央値 {:.1} ms、95% は {:.1} ms 以内、最長 {:.1} ms{}",
            times.len(),
            at(0.5),
            at(0.95),
            at(1.),
            if good { "" } else { "（目標の 16 ms を超えた）" }
        );
        good
    }
}

fn sample(folder: &Path) -> PathBuf {
    let path = folder.join("latency.csv");
    let mut text = String::from("番号,名前,日付,数,単価,金額,割合,区分,備考,印\r\n");
    for row in 1..ROWS {
        let (count, price) = (row % 97, row % 1009);
        text += &format!(
            "{row},名前{},2026/7/{},{count},{price},{},0.{:03},東,,1\r\n",
            row % 5000,
            row % 28 + 1,
            count * price,
            row % 1000
        );
    }
    std::fs::write(&path, text).unwrap();
    path
}

fn main() {
    let folder = std::env::args().nth(1).expect("作業用のフォルダを指定してください");
    let folder = std::path::absolute(folder).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    // SAFETY: ほかのスレッドを作る前に変える。ふだんの設定と控えに触れないため。
    unsafe { std::env::set_var("APPDATA", &folder) };
    let path = sample(&folder);

    gpui_platform::application().run(move |cx| {
        rust_crisp_sheet::input::bind_keys(cx);
        rust_crisp_sheet::grid::bind_keys(cx);
        let opening = rust_crisp_sheet::views::open_window(Some(path), false, cx);
        cx.spawn(async move |cx| {
            let window = opening.await.expect("窓を作れない");
            let mut s = Screen { window: window.into(), cx: cx.clone(), times: Vec::new() };
            // 読み終わるまで待つ。
            cx.background_executor().timer(Duration::from_secs(3)).await;
            s.key("down").await;
            s.times.clear();

            let mut good = true;
            for turn in 0..60 {
                for key in ["1", "2", "a", "left", "b"] {
                    s.key(key).await;
                }
                s.key(if turn % 2 == 0 { "enter" } else { "tab" }).await;
            }
            good &= s.report("打つ（10万行の表）");
            for turn in 0..60 {
                for key in ["down", "right", "shift-down", "left", "pagedown"] {
                    s.key(key).await;
                }
                s.click(600. + (turn % 5) as f32 * 40., 200. + (turn % 9) as f32 * 30.).await;
            }
            good &= s.report("選ぶ（10万行の表）");
            // 表の下で「=」を打つと、列の全体を調べて推測する。
            for turn in 0..40 {
                s.key("ctrl-end").await;
                s.key("down").await;
                for _ in 0..turn % 7 {
                    s.key("left").await;
                }
                s.times.truncate(s.times.len() - 2 - turn % 7);
                for key in ["=", "s", "u"] {
                    s.key(key).await;
                }
                s.key("escape").await;
                s.key("escape").await;
            }
            good &= s.report("数式を打つ（10万行の表）");
            for turn in 0..210 {
                // 機能の列を上から順に押す。
                s.click(44., 43. + 52. * (turn % 8) as f32).await;
            }
            good &= s.report("操作盤を開く（10万行の表）");
            // 表の上の参照を選び、範囲を下へ広げる。数え直しと枠の描き直しが加わる。
            s.key("ctrl-home").await;
            s.times.clear();
            for _ in 0..30 {
                for key in ["=", "1", "+", "down", "shift-down", "shift-right"] {
                    s.key(key).await;
                }
                s.key("escape").await;
            }
            good &= s.report("参照を選ぶ（10万行の表）");
            for _ in 0..30 {
                for key in ["=", "1", "+", "down"] {
                    s.key(key).await;
                }
                s.times.truncate(s.times.len() - 4);
                s.key("ctrl-shift-down").await;
                s.key("escape").await;
                s.times.pop();
            }
            // 10万行を1セルずつ調べるので、ほかより遅い。
            good &= s.report("参照をデータの端まで広げる（10万行の表）");
            s.key("ctrl-shift-u").await;
            for key in "=if(sum(b2:b9)>1,if(count(c2:c9)=5,1,2),if(sum(b2:b9)>5,3,4))".chars() {
                s.key(&key.to_string()).await;
            }
            s.times.clear();
            for _ in 0..40 {
                for key in ["left", "5", "backspace", "right", "ctrl-up", "ctrl-down"] {
                    s.key(key).await;
                }
            }
            good &= s.report("広げた欄で打つ（10万行の表）");
            println!("{}", if good { "目標を満たした" } else { "目標を満たさない" });
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
