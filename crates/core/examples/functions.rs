//! 使える関数の一覧（docs/FUNCTIONS.md）を作る。
//! `cargo run --example functions > docs/FUNCTIONS.md`

use rust_crisp_sheet_core::functions;

fn main() {
    let known = functions::starting_with("", usize::MAX);
    let mut missing: Vec<_> =
        functions::excel_names().filter(|name| !functions::exists(name)).collect();
    missing.sort_unstable();
    println!("# 使える関数\n");
    println!("`cargo run --example functions` で作る。手で直さない。\n");
    println!("## 使えるもの（{} 個）\n", known.len());
    print(&known);
    println!("\n## まだ使えないもの（Excel の関数のうち {} 個）\n", missing.len());
    println!("新しく打つと、使えないと知らせます。");
    println!("開いたファイルにあるときは、数式と、残っていた結果をそのまま保ちます。\n");
    print(&missing);
}

fn print(names: &[&str]) {
    let mut letter = None;
    for name in names {
        if name.chars().next() != letter {
            letter = name.chars().next();
            print!("{}- ", if name == &names[0] { "" } else { "\n" });
        } else {
            print!("、");
        }
        print!("`{name}`");
    }
    println!();
}
