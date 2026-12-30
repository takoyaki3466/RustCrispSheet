//! 速さの計測。`RUST_CRISP_SHEET_TIMING` にファイルの場所を入れて起動したときだけ動く。
//! 描いた時刻を、起動からのミリ秒で1行ずつ書く（`scripts/measure.py` が読む）。
//! 入力を受けて描いた行には、入力から画面が替わるまでのミリ秒も続けて書く。

use std::fs::File;
use std::io::Write as _;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use gpui::Window;

use crate::system;

static OUT: OnceLock<Option<Mutex<File>>> = OnceLock::new();
/// まだ描いていない、最も古い入力。
static INPUT: Mutex<Option<Instant>> = Mutex::new(None);

fn out() -> Option<&'static Mutex<File>> {
    OUT.get_or_init(|| {
        File::create(std::env::var_os("RUST_CRISP_SHEET_TIMING")?).ok().map(Mutex::new)
    })
    .as_ref()
}

/// キーを受けたときと、操作盤を開閉するときに呼ぶ。
pub fn input() {
    if out().is_some()
        && let Ok(mut input) = INPUT.lock()
    {
        input.get_or_insert_with(Instant::now);
    }
}

/// 1回描くごとに呼ぶ。
pub fn frame(window: &Window) {
    let Some(out) = out() else { return };
    let input = INPUT.lock().ok().and_then(|mut input| input.take());
    // 描き終わって、次の画面の更新が来た時刻を取る。
    window.on_next_frame(move |_, _| {
        if let (Some(at), Ok(mut file)) = (system::since_launch(), out.lock()) {
            let _ = write!(file, "{:.1}", at.as_secs_f64() * 1000.);
            if let Some(input) = input {
                let _ = write!(file, " {:.1}", input.elapsed().as_secs_f64() * 1000.);
            }
            let _ = writeln!(file);
        }
    });
}
