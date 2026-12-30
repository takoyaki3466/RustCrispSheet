//! 見た目の確認用。VBA のコードから SVG を作る。
//! `cargo run -p rust_crisp_sheet_macros --example draw -- コード.bas 出力先.svg`

fn main() {
    let mut args = std::env::args_os().skip(1);
    let code = std::fs::read_to_string(args.next().expect("コードの場所")).expect("読めない");
    let project = rust_crisp_sheet_macros::Project::from_code("Module1", &code);
    let chart = project.modules[0].procedures[0].chart().expect("流れ図にできない");
    std::fs::write(args.next().expect("出力先"), chart.to_svg()).expect("書けない");
}
