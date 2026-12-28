//! 速さの計測。`TABLE_EDITOR_TIMING` にファイルの場所を入れて起動したときだけ動く。
//! 描いた時刻を、起動からのミリ秒で1行ずつ書く（`scripts/measure.py` が読む）。

use std::fs::File;
use std::io::Write as _;
use std::sync::{Mutex, OnceLock};

use gpui::Window;

use crate::system;

static OUT: OnceLock<Option<Mutex<File>>> = OnceLock::new();

/// 1回描くごとに呼ぶ。
pub fn frame(window: &Window) {
    let out = OUT.get_or_init(|| {
        File::create(std::env::var_os("TABLE_EDITOR_TIMING")?).ok().map(Mutex::new)
    });
    if out.is_some() {
        // 描き終わって、次の画面の更新が来た時刻を取る。
        window.on_next_frame(|_, _| {
            if let (Some(Some(out)), Some(at)) = (OUT.get(), system::since_launch())
                && let Ok(mut file) = out.lock()
            {
                let _ = writeln!(file, "{:.1}", at.as_secs_f64() * 1000.);
            }
        });
    }
}
