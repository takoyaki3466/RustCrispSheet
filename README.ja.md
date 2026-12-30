<img src="crates/app/assets/app/icon.png" width="128" alt="RustCrispSheet のアイコン">

# RustCrispSheet

[English](README.md) | 日本語

Windows 11 用の軽い表計算アプリです。xlsx と CSV を開いて編集し、保存できます。

- 打った文字を勝手に変えません。先頭の 0 や `1-2` は、そのまま残ります。
- 広告、ログイン、AI、通信の機能はありません。
- 元のファイルは、保存したときだけ書き換えます。作業中の控えは別の場所に残り、異常終了しても戻せます。
- 開く・保存・大きい貼り付けは裏で動きます。開く処理は途中でやめられます。
- 数式のエラーは、原因と直し方を日本語で示します。数式を部品に分けて、途中の値も見られます。
- 数式を打ちながら、セルや範囲をマウスか矢印キーで選べます。入れ子の数式は、縦に広げて、いまの値を見ながら直せます。
- 周りの表から数式を推測し、関数を日本語で説明します。
- だれが、いつ、何を変えたかを残し、セルごとや版ごとに戻せます。
- 共有フォルダの同じ表を複数の人が変えても、保存のときに両方の変更を合わせます。
- ピボットテーブル、テーブル、コメント、名前、画像と図形を作り、直せます。Excel でも続きを直せます。
- 紙の割り付けを見てから、印刷か PDF への保存ができます。
- マクロ（VBA）を、流れ図と日本語の説明で読めます。実行はしません。

## 使い始める
「Releases」の zip を展開し、`RustCrispSheet.exe` を起動します。インストールは要りません。ファイルを窓に落としても開けます。
署名が付いていないため、初めての起動で「Windows によって PC が保護されました」と出ることがあります。配布元と SHA-256 を確かめてから、「詳細情報」→「実行」を選んでください。
操作は [使い方](docs/USAGE.md)、使える関数は [関数の一覧](docs/FUNCTIONS.md)、Excel との違いは [比較報告書](docs/EXCEL_COMPARISON.md) にあります。

## 対応している範囲
| | |
|---|---|
| 開く | `.xlsx` `.xlsm` `.csv` `.tsv` |
| 保存 | `.xlsx` `.xlsm`（マクロを含むものだけ） `.csv` `.tsv` |
| 大きさ | 1,048,576 行 × 16,384 列 |

マクロは実行しません。
xlsx に入っている、扱えない内容（スライサー、SmartArt など）は、できるだけそのまま残し、失うものは保存の前に知らせます。

## 作る
Rust 1.100 以降と、Visual Studio の C++ ビルドツール（Windows SDK を含む）が要ります。

```powershell
cargo build --release -p rust_crisp_sheet --bin RustCrispSheet
```

実行ファイルは `target/release/RustCrispSheet.exe` にできます。作業中の確認には、次を使います。

```powershell
cargo test -p rust_crisp_sheet_core -p rust_crisp_sheet_io -p rust_crisp_sheet_macros -p rust_crisp_sheet
```

```powershell
cargo deny check
```

依存を変えたら、`python scripts/licenses.py` でライセンスの一覧を作り直します。
配布用の zip は `python scripts/package.py` で `dist/` に作ります。
コードの構成は [構成図](docs/ARCHITECTURE.md) にあります。

## ライセンス
[MIT](LICENSE)。使っているライブラリは [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES) にまとめています。
`vendor/` は、変更した GPUI です（Apache License 2.0、[変更点](vendor/README.md)）。
