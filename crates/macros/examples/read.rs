//! 実際のファイルの確認用。`cargo run -p rust_crisp_sheet_macros --example read -- vbaProject.bin [出力先.svg]`
//! 中身は出さず、数だけを出す。

use std::time::Instant;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().expect("vbaProject.bin の場所");
    let bytes = std::fs::read(path).expect("読めない");
    let start = Instant::now();
    let found = match rust_crisp_sheet_macros::read(&bytes) {
        Ok(found) => found,
        Err(error) => return println!("{error}"),
    };
    let all: Vec<_> = found.modules.iter().flat_map(|m| &m.procedures).collect();
    let steps: usize = all.iter().map(|p| p.story.len()).sum();
    let known = all.iter().flat_map(|p| &p.story).filter(|s| s.known).count();
    let charts: Vec<_> = all.iter().filter_map(|p| p.chart()).collect();
    println!(
        "モジュール {}、手続き {}、流れ図 {}、文 {steps}（説明できた {known}）、{} ミリ秒",
        found.modules.len(),
        all.len(),
        charts.len(),
        start.elapsed().as_millis()
    );
    if let (Some(out), Some(chart)) = (args.next(), charts.iter().max_by_key(|c| c.nodes.len())) {
        std::fs::write(out, chart.to_svg()).expect("書けない");
    }
}
