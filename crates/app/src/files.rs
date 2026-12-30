//! ファイルの保存の手順と、読み書きの進み具合・名前の決め方。画面の部品には依存しない。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rust_crisp_sheet_io::diff::Difference;
use rust_crisp_sheet_io::merge::{Conflict, Pick};
use rust_crisp_sheet_io::{Document, Error, Result, Watch};

/// 保存する前に、利用者に確かめること。
#[derive(Clone, Debug, PartialEq)]
pub enum SaveQuestion {
    /// 保存すると失われるものがある。
    Losses(Vec<String>),
    /// 開いた後に、ほかのアプリが変更した。読めないなどで、統合を試せない。
    ChangedOutside,
    /// ほかの人と同じ所を変えた。どちらを使うか。
    Conflicts(Vec<Conflict>),
    /// 安全に統合できない。
    CannotMerge {
        reason: String,
        /// 自分の内容を、版に残したか。
        kept: bool,
        /// 相手の変更。
        theirs: Vec<Difference>,
    },
    /// このフォルダに、変更履歴と版を残すか。
    History,
}

/// 利用者が、承知のうえで保存すると答えたこと。1回の保存にだけ使い、次の保存では改めて確かめる。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SaveConsent {
    /// 失われてもよいと答えたもの。これ以外が失われるときは、もう一度確かめる。
    pub losses: Vec<String>,
    /// ほかのアプリの変更を上書きしてよい。
    pub overwrite: bool,
    /// 変更履歴と版を残すか。まだ答えていなければ `None`。
    pub history: Option<bool>,
    /// ほかの人と同じ所を変えたときに、選んだほう。
    pub picks: Vec<(Conflict, Pick)>,
}

#[derive(Debug, PartialEq)]
pub enum SaveOutcome {
    /// 保存した。値は、保存した内容の `Book::revision()`。
    Saved(u64),
    /// 何も書いていない。先に確かめることがある。
    Ask(SaveQuestion),
}

/// `path` に保存する。確かめることが残っていれば、書かずに返す。
/// `sheet` は、CSV に書くシート。
pub fn save(
    file: &mut Document,
    path: &Path,
    sheet: usize,
    consent: &SaveConsent,
    watch: &Watch,
) -> Result<SaveOutcome> {
    let losses = file.losses(path)?;
    if losses.iter().any(|lost| !consent.losses.contains(lost)) {
        return Ok(SaveOutcome::Ask(SaveQuestion::Losses(losses)));
    }
    let same = file.path().is_some_and(|current| same_file(current, path));
    let done = if same {
        file.save(sheet, consent.overwrite, watch)
    } else {
        file.save_as(path, sheet, watch)
    };
    match done {
        Ok(()) => Ok(SaveOutcome::Saved(file.book.revision())),
        Err(Error::ChangedOutside) => Ok(SaveOutcome::Ask(SaveQuestion::ChangedOutside)),
        Err(error) => Err(error),
    }
}

/// 同じファイルを指しているか。大文字と小文字、相対パスの違いは区別しない。
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// 種類を付けずに名前を入れたときは、xlsx にする。
/// 選ぶ画面は付ける前の名前しか確かめていないので、同じ名前のファイルがあれば断る。
pub fn with_default_extension(path: PathBuf) -> Result<PathBuf> {
    if path.extension().is_some() {
        return Ok(path);
    }
    let path = path.with_extension("xlsx");
    if path.exists() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return Err(Error::Unwritable(format!(
            "{name} は、すでにあります。上書きするときは、.xlsx まで入れてください"
        )));
    }
    Ok(path)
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
    use rust_crisp_sheet_core::Pos;
    use rust_crisp_sheet_core::style::StylePatch;
    use rust_crisp_sheet_core::{Area, Value};
    use rust_crisp_sheet_io::csv::CsvChoice;

    use super::*;

    /// テストごとに分けたフォルダ。終わったら消す。
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("te-app-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn open(path: &Path) -> Document {
        Document::open(path, CsvChoice::default(), &Watch::default()).unwrap()
    }

    fn put(file: &mut Document, at: Pos, text: &str) {
        file.book.type_text(0, at, text).unwrap();
    }

    #[test]
    fn saves_and_reopens_xlsx_and_asks_when_changed_outside() {
        let folder = Folder::new("outside");
        let path = folder.0.join("売上.xlsx");
        let watch = Watch::default();
        let consent = SaveConsent::default();
        let mut file = Document::new();
        put(&mut file, Pos::new(1, 1), "100");
        put(&mut file, Pos::new(2, 1), "=A1*2");
        let saved = save(&mut file, &path, 0, &consent, &watch).unwrap();
        assert_eq!(saved, SaveOutcome::Saved(file.book.revision()));
        assert!(!file.is_changed());

        // 別の場所で開いて変える。
        let mut other = open(&path);
        assert_eq!(other.book.value(0, Pos::new(2, 1)), Value::Number(200.));
        put(&mut other, Pos::new(1, 1), "7");
        save(&mut other, &path, 0, &consent, &watch).unwrap();

        // 黙って上書きしない。
        put(&mut file, Pos::new(1, 1), "9");
        assert_eq!(
            save(&mut file, &path, 0, &consent, &watch).unwrap(),
            SaveOutcome::Ask(SaveQuestion::ChangedOutside)
        );
        assert_eq!(open(&path).book.value(0, Pos::new(2, 1)), Value::Number(14.));
        let consent = SaveConsent { overwrite: true, ..consent };
        assert!(matches!(
            save(&mut file, &path, 0, &consent, &watch).unwrap(),
            SaveOutcome::Saved(_)
        ));
        assert_eq!(open(&path).book.value(0, Pos::new(2, 1)), Value::Number(18.));
    }

    #[test]
    fn asks_before_losing_formulas_or_formatting() {
        let folder = Folder::new("losses");
        let watch = Watch::default();
        let mut file = Document::new();
        put(&mut file, Pos::new(1, 1), "=1+2");
        let csv = folder.0.join("a.csv");
        let SaveOutcome::Ask(SaveQuestion::Losses(losses)) =
            save(&mut file, &csv, 0, &SaveConsent::default(), &watch).unwrap()
        else {
            panic!("数式が失われることを知らせていない");
        };
        assert!(!csv.exists());
        let consent = SaveConsent { losses, ..SaveConsent::default() };
        save(&mut file, &csv, 0, &consent, &watch).unwrap();
        assert_eq!(open(&csv).book.value(0, Pos::new(1, 1)), Value::Number(3.));

        let area = Area { first: Pos::new(1, 1), last: Pos::new(1, 1) };
        let bold = StylePatch { bold: Some(true), ..StylePatch::default() };
        file.book.apply_style(0, area, &bold).unwrap();
        let xlsx = folder.0.join("a.xlsx");
        // xlsx には、書式も数式も残る。
        assert!(matches!(
            save(&mut file, &xlsx, 0, &SaveConsent::default(), &watch).unwrap(),
            SaveOutcome::Saved(_)
        ));
        let again = open(&xlsx);
        assert!(again.book.style(0).get(Pos::new(1, 1)).bold);
        assert_eq!(again.book.formula(0, Pos::new(1, 1)).as_deref(), Some("=1+2"));
    }

    #[test]
    fn display_and_suggested_names() {
        assert_eq!(display_name(None, 1), "無題");
        assert_eq!(display_name(None, 2), "無題 2");
        assert_eq!(display_name(Some(Path::new("C:/work/sales.xlsx")), 1), "sales.xlsx");
        assert_eq!(suggested_save_name(None, "無題"), "無題.xlsx");
        let folder = Folder::new("names");
        let name = |name: &str| with_default_extension(folder.0.join(name));
        assert_eq!(name("a").unwrap(), folder.0.join("a.xlsx"));
        assert_eq!(name("a.csv").unwrap(), folder.0.join("a.csv"));
        std::fs::write(folder.0.join("a.xlsx"), "").unwrap();
        assert!(name("a").is_err());
        assert_eq!(
            suggested_save_name(Some(Path::new("C:/work/sales.csv")), "sales.csv"),
            "sales.csv"
        );
    }
}
