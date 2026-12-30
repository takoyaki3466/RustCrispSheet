# 構成

```mermaid
flowchart TD
    app["crates/app<br>画面（GPUI）"] --> io["crates/io<br>xlsx と CSV、控え"]
    app --> macros["crates/macros<br>マクロの読み取りと流れ図"]
    app --> core["crates/core<br>ブック、数式、履歴"]
    io --> core
    core --> engine["formualizer<br>計算エンジン"]
    app --> gpui["vendor/gpui<br>ガラスを描ける GPUI"]
```

`core` は画面とファイルを知りません。`io` は画面を知りません。`macros` は、マクロの入れ物のバイト列だけを受け取り、ほかの部品を知りません。

## 編集してから保存するまで

```mermaid
sequenceDiagram
    participant 画面
    participant ブック as ブック（core）
    participant 裏 as 裏の処理（io）
    participant ファイル
    画面->>ブック: 打った文字を渡す
    ブック->>ブック: 列の型と入力規則で読み、履歴に残して計算
    ブック-->>画面: 見える範囲の値
    裏->>ファイル: 10秒ごとに控えを書く
    画面->>裏: 保存
    裏->>ブック: 保存からの変更を取り出す
    裏->>ファイル: 一時ファイルに書き、元と置き換える
    裏->>ファイル: 変更履歴と版を .RustCrispSheet に書く
    裏-->>画面: 結果
```

## 主なファイル
| 場所 | 役割 |
|---|---|
| `core/src/book.rs` | ブック。すべての変更はここを通り、履歴に残る |
| `core/src/extras.rs` | 書式、結合、フィルター、条件付き書式、入力規則、グラフの置き場所 |
| `core/src/input.rs` | 打った文字を、数・日付・文字のどれと読むか |
| `core/src/explain.rs` | 数式のエラーの説明 |
| `core/src/help.rs`、`help/` | 関数の説明と引数の名前 |
| `core/src/suggest.rs` | 周りの表から数式を推測する |
| `core/src/breakdown.rs` | 数式を部品に分け、意味と途中の値を付ける |
| `core/src/entry.rs` | 参照が入る所の判定、`F4`、打っている数式の参照の一覧 |
| `core/src/unfold.rs` | 数式を、引数ごとの行に分ける |
| `core/src/merged.rs` | 結合を1つのセルと数える、並べ替え・貼り付けの計算 |
| `core/src/track.rs` | 保存してからの変更を、行や列が動いても追う |
| `core/src/table.rs` | テーブル。範囲、集計行、見た目 |
| `core/src/pivot.rs` | ピボットテーブル。元の表を1回読んで集計し、普通のセルとして書く |
| `core/src/print.rs` | 印刷の設定と、紙への割り付け |
| `core/src/figure.rs` | 画像と図形 |
| `core/src/chart.rs` | グラフの範囲を推定し、描く値と目盛りを求める |
| `io/src/file.rs` | 開く、保存する、置き換える |
| `io/src/csv/keep.rs` | 元のバイト列と突き合わせ、変えた欄だけを書き直す |
| `io/src/side.rs`、`journal.rs`、`versions.rs` | 隠しフォルダ、変更履歴、版 |
| `io/src/diff.rs` | 2つのブックのセルの違い |
| `io/src/merge.rs` | 開いたとき・自分・相手の3つを比べて、変更を合わせる |
| `io/src/presence.rs` | 開いている人の印 |
| `io/src/xlsx/` | 元の部品を残し、変えた所だけを書き直す |
| `io/src/xlsx/pivot.rs`・`figure.rs` | ピボットテーブルと、画像・図形の部品 |
| `io/src/backup.rs` | 控えと復元 |
| `macros/src/project.rs` | マクロの入れ物を読む。保護されていれば中身を出さない |
| `macros/src/source.rs`・`steps.rs`・`words.rs` | コードを文に分け、手続きの流れと日本語の説明にする |
| `macros/src/chart.rs`・`svg.rs` | 流れ図の配置と、SVG への書き出し |
| `app/src/history.rs` | 保存・開く・版へ戻すときの、履歴と版の手順 |
| `app/src/views.rs` | 窓の全体と、キーとマウスの振り分け |
| `app/src/grid/` | 表の状態と描画（見える範囲だけを描く） |
| `app/src/grid/pointing.rs`、`views/pointing.rs` | 参照を選ぶときの状態と、マウス・キー・色分け・枠の操作 |
| `app/src/views/formula.rs` | 数式の欄。縦に広げた行と、裏で求めた値 |
| `app/src/grid/wrap.rs`・`fit.rs` | 文字の折り返しの決まりと、行の高さの自動調整 |
| `app/src/views/` | 上の帯、機能の列と操作盤（`rail.rs`）、シートの一覧（`tabs.rs`）、広い文章欄（`writing.rs`）、確認の窓 |
| `app/src/views/sharing.rs` | 統合の確認、使用中の待ち受け、開いている人の表示 |
| `app/src/views/macros.rs` | マクロの操作盤と、流れ図の画面 |
| `app/src/views/tables.rs`・`pivots.rs`・`notes.rs`・`figures.rs`・`print.rs` | テーブル、ピボット、コメントと名前、画像と図形、印刷の画面 |
| `app/src/pen.rs`・`printing.rs` | 画面と紙に同じ絵を描く線と文字、紙への印刷と PDF |
| `app/src/imaging.rs` | 画像の読み込みと、PNG・JPEG への変換 |
| `app/src/grid/sections.rs` | 機能と見出しの区分け。細かい設定がどの機能に属するか |
| `app/src/views/screen_tests.rs` | 見えない窓で本物の画面を動かす操作テスト |
| `app/examples/latency.rs` | 操作の反応の速さの計測 |
| `app/src/log.rs` | エラーの記録。セルの内容は書かない |
