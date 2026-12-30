# Excel との比較報告書

作成：2026-12-30　対象：RustCrispSheet 0.1.0 と、Windows 版の Excel for Microsoft 365

## まとめ
- **RustCrispSheet が向く場面**：xlsx や CSV を手元で軽く編集する。打った文字やデータを勝手に変えられたくない。数式やマクロの意味を日本語で読みたい。
- **Excel が向く場面**：マクロを動かす。スライサーや多くの種類のグラフを使う。クラウド上で同時に編集する。Windows 以外でも使う。
- **速さの優劣は、この報告書では判断できません。** Excel の速さを同じ条件で測っていないためです。

## 比べ方
- Excel の内容は、Microsoft の公式ページで確かめたものだけを書き、番号で出典を示します。確かめていない項目は「未確認」とします。
- RustCrispSheet の内容は、コード、テスト、計測の記録によります。
- 作ったのは RustCrispSheet の開発側です。中立の第三者による評価ではありません。

## 動かす環境
| | RustCrispSheet | Excel for Microsoft 365 |
|---|---|---|
| OS | Windows 11（64 ビット） | Windows 11、macOS、Android、iOS [1] |
| 必要な空き容量 | 実行ファイルは 42.9 MB | 4 GB（Windows の Microsoft 365 全体）[1] |
| 必要なメモリ | 決めていない（空の表で 68〜73 MB を使用） | 4 GB、32 ビット版は 2 GB（パソコン全体）[1] |
| 費用 | 無料（MIT ライセンス） | サブスクリプション [1] |
| 通信とサインイン | どちらの機能もない | 自動保存と共同編集は、クラウドの保存先を使う [2][3] |
| 画面の言葉 | 日本語だけ | 未確認 |

容量とメモリは、左が1つのアプリの実測値、右が Microsoft 365 全体の必要条件です。そのまま大小を比べることはできません。

## ファイル
| | RustCrispSheet | Excel |
|---|---|---|
| `.xlsx` `.xlsm` `.csv` | 開く、保存 | 開く、保存 [4] |
| タブ区切り | `.tsv` を開く、保存。`.txt` も開ける | `.txt` を開く、保存 [4] |
| `.xls` `.xlsb` `.ods` | 非対応 | 開く、保存 [4] |
| PDF | 保存だけ（Windows の Microsoft Print to PDF を使う） | 保存 [4] |
| CSV の保存 | 変えていない行と欄を、引用符や改行まで元のまま残す | 今のシートだけを保存する [5]。元の書き方を残すかは未確認 |

RustCrispSheet は、スライサーや SmartArt など、扱えない内容もできるだけ xlsx の中に残します。失うものは、保存の前に知らせます。

## 大きさの上限
| | RustCrispSheet | Excel [6] |
|---|---|---|
| 行と列 | 1,048,576 行 × 16,384 列 | 同じ |
| 元に戻せる回数 | 1,000 回（ブックごと） | 100 回 |

## 入力とデータの扱い
| | RustCrispSheet | Excel |
|---|---|---|
| 先頭の 0（`007`） | 文字のまま残す | 初期設定では数値に変わり、0 が消える。設定で止められる [7] |
| 16桁以上の数字 | 文字のまま残す | 初期設定では15桁までを残す。設定で止められる [7] |
| `MARCH1` のような文字 | 文字のまま残す | 初期設定では日付に変わる。設定で止められる [7] |
| `1-2` のような文字 | 文字のまま残す。日付にする列は選べる | 上の設定で止めても、記号や空白を含むものは日付になることがある [7] |
| 元のファイルの更新 | 保存したときだけ | OneDrive や SharePoint のファイルでは、初期設定で数秒ごとに自動保存 [2] |

## 数式
| | RustCrispSheet | Excel |
|---|---|---|
| 関数の数 | 462 個 | 公式の一覧で 516 個 [8] |
| 上の 516 個のうち使えるもの | 452 個（約 88%） | すべて |

- 数は、公式の一覧と [関数の一覧](FUNCTIONS.md) を、名前で突き合わせたものです。
- 使えない主な関数：`MMULT`、`MINVERSE`、`MDETERM`、`GETPIVOTDATA`、`GROUPBY`、`PIVOTBY`、`STOCKHISTORY`、`WEBSERVICE`、`CUBE` で始まる関数、`FORECAST.ETS` 系、債券の関数の多く（`DURATION`、`DISC` など）。
- 開いたファイルに使えない関数があるときは、数式と、残っていた結果をそのまま保ちます。
- RustCrispSheet には、周りの表からの数式の推測、部品ごとの意味と途中の値の表示、エラーの原因と直し方の説明があります。どれも日本語で、通信せずに動きます。

## 機能
| | RustCrispSheet | Excel |
|---|---|---|
| グラフ | 5種類（縦棒、横棒、折れ線、円、散布図） | 左の種類のほか、面、株価、等高線、レーダー、ツリーマップ、ウォーターフォール、マップなど [9] |
| ピボットテーブル | 作成と編集。集計は合計、個数、平均、最大、最小。形は1種類 | あり。上限も公開されている [6] |
| スライサー | 作れない。ファイルには残す | あり [10] |
| マクロ（VBA） | 実行しない。流れ図と日本語の説明で読める | 実行できる [11] |
| 変更履歴 | 手元のフォルダに残す。セルごと、版ごとに戻せる | 過去 365 日の変更を、だれが、いつ、何を変えたかで見られる [12] |
| 複数人での編集 | 共有フォルダで、保存のときに両方の変更を合わせる。リアルタイムではない | 同時に編集できる。Microsoft 365 の契約と、OneDrive か SharePoint が要る [3] |

## 速さ
Excel は測っていません。下は RustCrispSheet だけの実測値です。

| 項目 | RustCrispSheet | Excel |
|---|---|---|
| 起動（中央値） | 0.48 秒 | 未計測 |
| 100万行×10列の CSV を開く | 2.4〜2.5 秒 | 未計測 |
| 100万行×10列の xlsx を開く | 4.4 秒 | 未計測 |
| 同じ xlsx を直して保存 | 6.2 秒 | 未計測 |
| 10万個の数式の一括入力 | 2.6 秒 | 未計測 |
| 100万行のピボットテーブルの作成と更新 | 1.0〜1.4 秒（その間は画面が止まる） | 未計測 |
| 10万行の表のスクロール | 60 fps | 未計測 |

- 計測：2026-12-30、開発中の版（名前を変える前）。パソコンは AMD Ryzen AI 7 350、メモリ 32 GB（使える量は約 30 GB）、Windows 11。
- CSV を開く時間と一括入力は、ほかの項目より前の版で測りました。
- 電源の状態やほかのアプリの負荷で変わります。以前の計測では、バッテリー駆動のときに起動が 0.58 秒でした。

## RustCrispSheet の弱い所
- マクロを実行できません。
- 使えない関数が、公式の一覧のうち 64 個あります。
- グラフの種類と、ピボットテーブルの機能が限られています。
- Windows 11 でしか動かず、画面は日本語だけです。
- 署名が付いていないため、初めての起動で Windows の警告が出ることがあります。
- 最初の版なので、使われた実績がまだほとんどありません。大事なファイルは、写しを取ってから開いてください。

## 出典
2026-12-30 に確認しました。Excel の機能は、版や契約によって違うことがあります。

1. [System requirements for Microsoft 365 for home use](https://support.microsoft.com/en-us/office/system-requirements/system-requirements-for-microsoft-365-for-home-use)
2. [What is AutoSave?](https://support.microsoft.com/en-us/office/collab-files/what-is-autosave)
3. [Collaborate on Excel workbooks at the same time with co-authoring](https://support.microsoft.com/en-us/excel/get-started/collaborate-on-excel-workbooks-at-the-same-time-with-co-authoring)
4. [File formats that are supported in Excel](https://support.microsoft.com/en-us/excel/file-formats-that-are-supported-in-excel)
5. [Save a workbook to text format (.txt or .csv)](https://support.microsoft.com/en-us/excel/save-a-workbook-to-text-format-txt-or-csv)
6. [Excel specifications and limits](https://support.microsoft.com/en-us/excel/excel-specifications-and-limits)
7. [Data import and analysis options in Excel](https://support.microsoft.com/en-us/excel/data-import-and-analysis-options-in-excel)
8. [Excel functions (alphabetical)](https://support.microsoft.com/en-us/excel/excel-functions-alphabetical)
9. [Available chart types in Office](https://support.microsoft.com/en-us/excel/available-chart-types-in-office)
10. [Use slicers to filter data](https://support.microsoft.com/en-us/excel/get-started/use-slicers-to-filter-data)
11. [Run a macro in Excel](https://support.microsoft.com/en-us/excel/run-a-macro-in-excel)
12. [Show changes made in a workbook](https://support.microsoft.com/en-au/excel/show-changes-that-were-made-in-a-workbook)

Excel と Microsoft 365 は、Microsoft Corporation の商標です。RustCrispSheet は Microsoft と関係がありません。
