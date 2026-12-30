<img src="crates/app/assets/app/icon.png" width="128" alt="RustCrispSheet icon">

# RustCrispSheet

English | [日本語](README.ja.md)

A lightweight spreadsheet app for Windows 11, written in Rust. It opens, edits, and saves xlsx and CSV files. The app's interface and detailed guides are in Japanese.

- Keeps what you type. Leading zeros and entries such as `1-2` stay as they are.
- No ads, sign-in, AI, or network features.
- Changes the original file only when you save. Working backups are kept elsewhere, so you can recover after a crash.
- Opens, saves, and pastes large data in the background. You can cancel opening a file partway through.
- Explains the cause of formula errors and how to fix them, in Japanese. You can also break a formula into parts and see the intermediate values.
- Lets you pick cells and ranges with the mouse or arrow keys while typing a formula. Nested formulas can be expanded vertically and edited with their current values in view.
- Suggests formulas based on the surrounding table and explains functions in Japanese.
- Records who changed what and when. You can restore a single cell or an entire version.
- Merges both sets of changes on save when several people edit the same file in a shared folder.
- Creates and edits pivot tables, tables, comments, names, images, and shapes. You can continue editing them in Excel.
- Shows the page layout before you print or save as PDF.
- Shows VBA macros as flowcharts with explanations in Japanese. Macros are never run.

## Getting started
Extract the zip from Releases and start `RustCrispSheet.exe`. No installation is needed. You can also open a file by dropping it onto the window.

The app is not signed, so Windows may show "Windows protected your PC" the first time you start it. Check the source and the SHA-256 hash, then choose **More info** > **Run anyway**.

See the [user guide](docs/USAGE.md), the [function list](docs/FUNCTIONS.md), and the [comparison with Excel](docs/EXCEL_COMPARISON.md) (all in Japanese).

## Supported files
| | |
|---|---|
| Open | `.xlsx` `.xlsm` `.csv` `.tsv` |
| Save | `.xlsx` `.xlsm` (only for files that contain macros) `.csv` `.tsv` |
| Size | 1,048,576 rows × 16,384 columns |

Content in xlsx files that the app cannot edit, such as slicers and SmartArt, is preserved where possible. The app tells you before saving if anything will be lost.

## Building
You need Rust 1.100 or later and the Visual Studio C++ build tools, including the Windows SDK.

```powershell
cargo build --release -p rust_crisp_sheet --bin RustCrispSheet
```

The executable is created at `target/release/RustCrispSheet.exe`. Use these commands to check your changes:

```powershell
cargo test -p rust_crisp_sheet_core -p rust_crisp_sheet_io -p rust_crisp_sheet_macros -p rust_crisp_sheet
```

```powershell
cargo deny check
```

After changing dependencies, run `python scripts/licenses.py` to regenerate the license list.
Run `python scripts/package.py` to create the distribution zip in `dist/`.
The code structure is described in the [architecture document](docs/ARCHITECTURE.md) (in Japanese).

## License
[MIT](LICENSE). Licenses for the libraries used are listed in [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).
`vendor/` contains a modified version of GPUI (Apache License 2.0, [changes](vendor/README.md)).

Excel is a trademark of Microsoft Corporation. This project is not affiliated with Microsoft.
