//! 実行ファイルにアイコンを入れる。GPUI は、番号 1 のアイコンを窓にも使う。

fn main() {
    println!("cargo:rerun-if-changed=assets/app/app.rc");
    println!("cargo:rerun-if-changed=assets/app/icon.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_resource::compile("assets/app/app.rc", embed_resource::NONE)
            .manifest_required()
            .expect("アイコンを入れられません");
    }
}
