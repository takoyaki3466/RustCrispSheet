# 構成

```mermaid
flowchart TD
    app["crates/app<br>画面（GPUI）"] --> io["crates/io<br>xlsx と CSV、控え"]
    app --> core["crates/core<br>ブック、数式、履歴"]
    io --> core
    core --> engine["formualizer<br>計算エンジン"]
    app --> gpui["vendor/gpui<br>ガラスを描ける GPUI"]
```

`core` は画面とファイルを知りません。`io` は画面を知りません。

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
    裏->>ファイル: 一時ファイルに書き、元と置き換える
    裏-->>画面: 結果
```

## 主なファイル
| 場所 | 役割 |
|---|---|
| `core/src/book.rs` | ブック。すべての変更はここを通り、履歴に残る |
| `core/src/extras.rs` | 書式、結合、フィルター、条件付き書式、入力規則、グラフの置き場所 |
| `core/src/input.rs` | 打った文字を、数・日付・文字のどれと読むか |
| `core/src/explain.rs` | 数式のエラーの説明 |
| `core/src/chart.rs` | グラフの範囲を推定し、描く値と目盛りを求める |
| `io/src/file.rs` | 開く、保存する、置き換える |
| `io/src/xlsx/` | 元の部品を残し、変えた所だけを書き直す |
| `io/src/backup.rs` | 控えと復元 |
| `app/src/views.rs` | 窓の全体と、キーとマウスの振り分け |
| `app/src/grid/` | 表の状態と描画（見える範囲だけを描く） |
| `app/src/grid/wrap.rs`・`fit.rs` | 文字の折り返しの決まりと、行の高さの自動調整 |
| `app/src/views/` | 上の帯、機能の列と操作盤（`rail.rs`）、シートの一覧（`tabs.rs`）、広い文章欄（`writing.rs`）、確認の窓 |
| `app/src/grid/sections.rs` | 機能と見出しの区分け。細かい設定がどの機能に属するか |
| `app/src/views/screen_tests.rs` | 見えない窓で本物の画面を動かす操作テスト |
| `app/examples/latency.rs` | 操作の反応の速さの計測 |
| `app/src/log.rs` | エラーの記録。セルの内容は書かない |
