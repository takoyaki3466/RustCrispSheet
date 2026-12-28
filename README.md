# TableEditor

Windows 11 用の軽い表計算アプリです。xlsx と CSV を開いて編集し、保存できます。

- 打った文字を勝手に変えません。先頭の 0 や `1-2` は、そのまま残ります。
- 広告、ログイン、AI、通信の機能はありません。
- 元のファイルは、保存したときだけ書き換えます。作業中の控えは別の場所に残り、異常終了しても戻せます。
- 開く・保存・大きい貼り付けは裏で動きます。開く処理は途中でやめられます。
- 数式のエラーは、原因と直し方を日本語で示します。

## 使い始める
インストールは要りません。`TableEditor.exe` を起動します。ファイルを窓に落としても開けます。
操作は [使い方](docs/USAGE.md)、使える関数は [関数の一覧](docs/FUNCTIONS.md) にあります。

## 対応している範囲
| | |
|---|---|
| 開く | `.xlsx` `.xlsm` `.csv` `.tsv` |
| 保存 | `.xlsx` `.xlsm`（マクロを含むものだけ） `.csv` `.tsv` |
| 大きさ | 1,048,576 行 × 16,384 列 |

マクロは実行しません。ピボットテーブル、印刷、コメントや画像の編集にはまだ対応していません。
xlsx に入っていたこれらの内容は、できるだけそのまま残し、失うものは保存の前に知らせます。

## 作る
Rust 1.100 以降と、Visual Studio の C++ ビルドツールが要ります。

```powershell
cargo build --release -p table_editor --bin TableEditor
```

実行ファイルは `target/release/TableEditor.exe` にできます。作業中の確認には、次を使います。

```powershell
cargo test -p table_editor_core -p table_editor_io -p table_editor
```

```powershell
cargo deny check
```

依存を変えたら、`python scripts/licenses.py` でライセンスの一覧を作り直します。
コードの構成は [構成図](docs/ARCHITECTURE.md) にあります。

## ライセンス
[MIT](LICENSE)。使っているライブラリは [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES) にまとめています。
`vendor/` は、変更した GPUI です（Apache License 2.0、[変更点](vendor/README.md)）。
