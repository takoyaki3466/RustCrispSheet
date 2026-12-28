//! ファイルの開閉の受け渡し。画面と入出力を切り離し、テストではメモリ上の保存先を使えるようにする。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use table_editor_core::address::MAX_COLUMNS;
use table_editor_core::{Book, Cell, ColumnKind, Pos};
use table_editor_io::{Error, Result, Watch};

/// ファイルの読み書き。画面からはこの入口だけを使う。
pub trait Storage: Send + Sync {
    fn open(&self, path: &Path, watch: &Watch) -> Result<Book>;
    fn save(&self, book: &Book, path: &Path, watch: &Watch) -> Result<()>;
}

/// まだ使えない読み書き。利用者に正直に伝える。
#[derive(Debug, Default)]
pub struct UnavailableStorage;

impl Storage for UnavailableStorage {
    fn open(&self, _path: &Path, _watch: &Watch) -> Result<Book> {
        Err(Error::Unsupported("ファイルの読み込みはまだ使えません"))
    }

    fn save(&self, _book: &Book, _path: &Path, _watch: &Watch) -> Result<()> {
        Err(Error::Unsupported("ファイルの保存はまだ使えません"))
    }
}

#[derive(Clone, Debug)]
struct SheetSnapshot {
    name: String,
    cells: Vec<(Pos, Cell)>,
    kinds: Vec<(u32, ColumnKind)>,
}

#[derive(Clone, Debug)]
struct BookSnapshot {
    sheets: Vec<SheetSnapshot>,
}

impl BookSnapshot {
    fn capture(book: &Book) -> Self {
        let mut sheets = Vec::new();
        for (index, name) in book.sheet_names().enumerate() {
            let mut cells = Vec::new();
            book.visit_rows(index, |row, used| {
                for entry in used {
                    if entry.cell != Cell::default() {
                        cells.push((Pos::new(row, entry.column), entry.cell.clone()));
                    }
                }
                true
            });
            let (_, max_col) = book.size(index);
            let col_limit = max_col.max(cells.iter().map(|(p, _)| p.column).max().unwrap_or(0));
            let mut kinds = Vec::new();
            for column in 1..=col_limit.min(MAX_COLUMNS) {
                let kind = book.column_kind(index, column);
                if kind != ColumnKind::Auto {
                    kinds.push((column, kind));
                }
            }
            sheets.push(SheetSnapshot { name: name.to_owned(), cells, kinds });
        }
        Self { sheets }
    }

    fn restore(&self) -> Result<Book> {
        let mut book = Book::new();
        if self.sheets.is_empty() {
            return Ok(book);
        }
        // 元の名前にぶつからない仮名を通してから並べ直す。
        book.rename_sheet(0, "__restore_tmp_0__")?;
        for (i, sheet) in self.sheets.iter().enumerate() {
            if i > 0 {
                book.add_sheet()?;
            }
            book.rename_sheet(i, &sheet.name)?;
        }
        for (i, sheet) in self.sheets.iter().enumerate() {
            for &(column, kind) in &sheet.kinds {
                book.set_column_kind(i, column, kind)?;
            }
            if !sheet.cells.is_empty() {
                book.set_cells(i, "読み込み", sheet.cells.clone())?;
            }
        }
        Ok(book)
    }
}

/// テスト用のメモリ上の保存先。
#[derive(Debug, Default)]
pub struct MemoryStorage {
    files: Mutex<BTreeMap<PathBuf, BookSnapshot>>,
}

impl MemoryStorage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.files.lock().is_ok_and(|files| files.contains_key(path))
    }

    pub fn len(&self) -> usize {
        self.files.lock().map_or(0, |files| files.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Storage for MemoryStorage {
    fn open(&self, path: &Path, _watch: &Watch) -> Result<Book> {
        let snapshot = {
            let files = self
                .files
                .lock()
                .map_err(|_| Error::Damaged("保存先の状態が壊れています".to_owned()))?;
            files.get(path).cloned().ok_or_else(|| {
                Error::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("{} が見つかりません", path.display()),
                ))
            })?
        };
        snapshot.restore()
    }

    fn save(&self, book: &Book, path: &Path, _watch: &Watch) -> Result<()> {
        let snapshot = BookSnapshot::capture(book);
        let mut files = self
            .files
            .lock()
            .map_err(|_| Error::Damaged("保存先の状態が壊れています".to_owned()))?;
        files.insert(path.to_path_buf(), snapshot);
        Ok(())
    }
}

/// 裏で動いている読み書きの種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Open,
    Save,
}

/// 裏で動いている読み書きの進み具合と中止。
#[derive(Clone, Debug)]
pub struct FileJob {
    pub kind: JobKind,
    pub path: PathBuf,
    pub watch: Arc<Watch>,
}

impl FileJob {
    pub fn new(kind: JobKind, path: PathBuf) -> Self {
        Self { kind, path, watch: Arc::new(Watch::default()) }
    }

    pub fn progress(&self) -> f32 {
        self.watch.progress()
    }

    pub fn cancel(&self) {
        self.watch.cancel();
    }

    pub fn label(&self) -> String {
        let name = self.path.file_name().and_then(|name| name.to_str()).unwrap_or("ファイル");
        match self.kind {
            JobKind::Open => format!("{name} を開いています"),
            JobKind::Save => format!("{name} を保存しています"),
        }
    }
}

/// ブックの表示名。パスがあればファイル名、なければ「無題」を使う。
pub fn display_name(path: Option<&Path>, untitled_number: usize) -> String {
    if let Some(name) = path.and_then(|p| p.file_name()).and_then(|n| n.to_str())
        && !name.is_empty()
    {
        return name.to_owned();
    }
    if untitled_number <= 1 { "無題".to_owned() } else { format!("無題 {untitled_number}") }
}

/// 名前を付けて保存するときの、最初のフォルダ。
pub fn default_save_dir(current: Option<&Path>) -> PathBuf {
    current
        .and_then(Path::parent)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(crate::system::documents)
}

/// 名前を付けて保存するときの、最初のファイル名。
pub fn suggested_save_name(current: Option<&Path>, title: &str) -> String {
    if let Some(name) = current.and_then(|p| p.file_name()).and_then(|n| n.to_str())
        && !name.is_empty()
    {
        return name.to_owned();
    }
    format!("{title}.xlsx")
}

#[cfg(test)]
mod tests {
    use super::*;
    use table_editor_core::{Content, Value};

    #[test]
    fn unavailable_storage_reports_unsupported() {
        let storage = UnavailableStorage;
        let watch = Watch::default();
        let path = Path::new("sample.xlsx");
        assert!(matches!(storage.open(path, &watch), Err(Error::Unsupported(_))));
        let book = Book::new();
        assert!(matches!(storage.save(&book, path, &watch), Err(Error::Unsupported(_))));
    }

    #[test]
    fn memory_storage_round_trips_sheets_cells_and_formulas() {
        let storage = MemoryStorage::new();
        let watch = Watch::default();
        let path = PathBuf::from("test/book.xlsx");

        let mut book = Book::new();
        book.rename_sheet(0, "売上").unwrap();
        book.set_column_kind(0, 2, ColumnKind::Text).unwrap();
        book.type_text(0, Pos::new(1, 1), "100").unwrap();
        book.type_text(0, Pos::new(2, 1), "250").unwrap();
        book.type_text(0, Pos::new(3, 1), "=SUM(A1:A2)").unwrap();
        book.type_text(0, Pos::new(1, 2), "007").unwrap();
        let second = book.add_sheet().unwrap();
        book.rename_sheet(second, "集計").unwrap();
        book.type_text(second, Pos::new(1, 1), "=売上!A3*2").unwrap();

        storage.save(&book, &path, &watch).unwrap();
        assert!(storage.contains(&path));
        assert_eq!(storage.len(), 1);

        let loaded = storage.open(&path, &watch).unwrap();
        let names: Vec<_> = loaded.sheet_names().collect();
        assert_eq!(names, vec!["売上", "集計"]);
        assert_eq!(loaded.value(0, Pos::new(3, 1)), Value::Number(350.));
        assert_eq!(loaded.cell(0, Pos::new(1, 2)).content, Content::Text("007".to_owned()));
        assert_eq!(loaded.column_kind(0, 2), ColumnKind::Text);
        assert_eq!(loaded.value(1, Pos::new(1, 1)), Value::Number(700.));
    }

    #[test]
    fn memory_storage_missing_file_returns_not_found() {
        let storage = MemoryStorage::new();
        let watch = Watch::default();
        match storage.open(Path::new("missing.xlsx"), &watch) {
            Ok(_) => panic!("存在しないファイルが開けてしまった"),
            Err(err) => {
                assert!(matches!(err, Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound));
            }
        }
    }

    #[test]
    fn display_and_suggested_names() {
        assert_eq!(display_name(None, 1), "無題");
        assert_eq!(display_name(None, 2), "無題 2");
        assert_eq!(display_name(Some(Path::new("C:/work/sales.xlsx")), 1), "sales.xlsx");
        assert_eq!(suggested_save_name(None, "無題"), "無題.xlsx");
        assert_eq!(
            suggested_save_name(Some(Path::new("C:/work/sales.csv")), "sales.csv"),
            "sales.csv"
        );
    }
}
