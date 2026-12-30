//! 変更履歴（N5）と版（N7）の手順。画面の部品には依存しない。どれも裏のスレッドで動かす。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use rust_crisp_sheet_core::layout::Structure;
use rust_crisp_sheet_core::{Cell, Content};
use rust_crisp_sheet_io::csv::{CsvChoice, CsvStyle};
use rust_crisp_sheet_io::diff::{self, Difference};
use rust_crisp_sheet_io::journal::{self, Entry, Journal, Record};
use rust_crisp_sheet_io::merge::{self, Merged};
use rust_crisp_sheet_io::side::Side;
use rust_crisp_sheet_io::versions::{self, Version};
use rust_crisp_sheet_io::{Document, Error, Result, Watch};

use crate::files::{self, SaveConsent, SaveOutcome, SaveQuestion, same_file};

/// ほかのアプリでの変更を残すときの名前。
pub const OUTSIDE: &str = "ほかのアプリ";
/// 履歴を残し始める前からあった内容。だれが作ったかは分からない。
pub const ORIGINAL: &str = "はじめの内容";
/// 版へ戻す前の、保存していない内容に付ける名前。
pub const BEFORE_RETURN: &str = "戻す前の内容";
/// 比べて残す違いの上限。
const MAX_DIFFERENCES: usize = 100_000;
/// 1件の記録に入れるセルの数と、文字の量の目安。大きい記録は、読む側が断る。
const RECORD_CELLS: usize = 50_000;
const RECORD_BYTES: usize = 8 << 20;
/// 統合できなかったときに、版に残す自分の内容の名前。
pub const UNMERGED: &str = "統合できなかった自分の内容";
/// 統合している間にまた保存されたときに、やり直す回数。
const MERGES: usize = 5;

/// 履歴に名前を残す人と、残さないと答えたフォルダ。
#[derive(Clone, Debug, Default)]
pub struct Keeping {
    pub user: String,
    /// 履歴のファイルを分ける名前。同じ人でも、パソコンごとに分ける。
    pub writer: String,
    pub declined: Vec<PathBuf>,
}

impl Keeping {
    pub fn declines(&self, file: &Path) -> bool {
        file.parent().is_some_and(|folder| self.declined.iter().any(|known| known == folder))
    }

    /// 履歴と版の置き場所。断ったフォルダと、まだ作っていないフォルダでは `None`。
    pub fn side(&self, file: &Path) -> Option<Side> {
        if self.declines(file) { None } else { Side::find(file) }
    }
}

/// 履歴と版の処理のスタックの大きさ。いくつものブックを開いて比べるので、
/// 画面の裏のスレッドの大きさでは足りないことがある。
const STACK: usize = 32 << 20;

/// `run` を、広いスタックのスレッドで動かして待つ。裏のスレッドから呼ぶ。
pub fn with_room<T: Send + 'static>(run: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let thread = std::thread::Builder::new().stack_size(STACK).spawn(run)?;
    thread.join().unwrap_or_else(|_| Err(Error::Damaged("処理の途中で失敗しました".to_owned())))
}

/// 保存の結果。
#[derive(Debug)]
pub struct Saved {
    pub outcome: SaveOutcome,
    /// 保存はできたが、履歴か版を残せなかったわけ。
    pub trouble: Option<Error>,
}

/// 保存の前に取り込んだ、ほかの人の変更。その後で保存に失敗しても、ブックには入っている。
#[derive(Debug, Default)]
pub struct Taken {
    /// 取り込んだか。取り込むと、ブックの中身が入れ替わることがある。
    pub any: bool,
    /// 取り込んだ変更の数。
    pub count: usize,
    /// 相手の変更で動いた行と列。シートの番号は、取り込む前のもの。
    pub moved: Vec<Structure>,
}

/// `path` に保存し、認められていれば変更履歴と版を残す。
/// 履歴を残せなくても、保存は成功とする。
/// 開いた後にほかの人が変えていれば、その変更をセルごとに取り込んでから保存する（N7）。
pub fn save(
    file: &mut Document,
    path: &Path,
    sheet: usize,
    consent: &SaveConsent,
    keeping: &Keeping,
    watch: &Watch,
    taken: &mut Taken,
) -> Result<Saved> {
    let ask = |question| Ok(Saved { outcome: SaveOutcome::Ask(question), trouble: None });
    // 失われるものがあれば、先にそちらを確かめる。
    let losses = file.losses(path)?;
    if losses.iter().any(|lost| !consent.losses.contains(lost)) {
        return ask(SaveQuestion::Losses(losses));
    }
    let kept = keeping.side(path).is_some() || keeping.declines(path);
    if !kept && consent.history.is_none() {
        return ask(SaveQuestion::History);
    }
    let same = file.path().is_some_and(|current| same_file(current, path));
    for turn in 1.. {
        // 消されたファイルとは、統合できない。
        let merges = same && !consent.overwrite && turn <= MERGES && path.exists();
        if merges
            && file.changed_outside()?
            && let Some(question) = take_outside(file, path, sheet, consent, keeping, watch, taken)?
        {
            return ask(question);
        }
        let saved = save_once(file, path, sheet, consent, keeping, watch)?;
        if merges && saved.outcome == SaveOutcome::Ask(SaveQuestion::ChangedOutside) {
            continue;
        }
        return Ok(saved);
    }
    unreachable!("上の繰り返しは、必ず返る")
}

/// ほかの人の変更を取り込む。確かめることがあれば返す。
fn take_outside(
    file: &mut Document,
    path: &Path,
    sheet: usize,
    consent: &SaveConsent,
    keeping: &Keeping,
    watch: &Watch,
    taken: &mut Taken,
) -> Result<Option<SaveQuestion>> {
    // 相手の変更は、相手のものとして履歴に残す。残せなくても、統合は続ける。
    match note_outside(path, keeping, watch) {
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(error) => crate::log::failed("変更履歴", &error),
        Ok(_) => {}
    }
    match file.merge_outside(sheet, &consent.picks, watch) {
        Ok(Merged::Done { taken: count, moved }) => {
            taken.any = true;
            taken.count += count;
            taken.moved.extend(moved);
            Ok(None)
        }
        Ok(Merged::Ask(conflicts)) => Ok(Some(SaveQuestion::Conflicts(conflicts))),
        Ok(Merged::Refused(refusal)) => {
            let kept = match keeping.side(path) {
                Some(side) => {
                    keep_unsaved(file, path, sheet, &side, &keeping.user, UNMERGED, watch)
                        .inspect_err(|error| crate::log::failed("版", error))
                        .is_ok()
                }
                None => false,
            };
            let (reason, theirs) = (refusal.reason, refusal.theirs);
            Ok(Some(SaveQuestion::CannotMerge { reason, kept, theirs }))
        }
        // 相手のファイルが壊れているなど。上書きするかどうかは、利用者が決める。
        Err(Error::Damaged(_) | Error::Unsupported(_) | Error::TooBig(_)) => {
            Ok(Some(SaveQuestion::ChangedOutside))
        }
        Err(error) => Err(error),
    }
}

/// 保存していない内容を、名前を付けた版として残す。CSV に書けないものがあれば断る。
fn keep_unsaved(
    file: &Document,
    path: &Path,
    sheet: usize,
    side: &Side,
    user: &str,
    name: &str,
    watch: &Watch,
) -> Result<()> {
    let lost = file.losses(path)?;
    if !lost.is_empty() {
        return Err(Error::Unwritable(format!(
            "今の内容のうち、{}は版に残せません。別の名前で .xlsx に保存してから、戻してください",
            lost.join("、")
        )));
    }
    let scratch = Scratch::new(path)?;
    file.write_copy(&scratch.file, sheet, watch)?;
    versions::keep(side, &scratch.file, user, Some(name)).map(drop)
}

fn save_once(
    file: &mut Document,
    path: &Path,
    sheet: usize,
    consent: &SaveConsent,
    keeping: &Keeping,
    watch: &Watch,
) -> Result<Saved> {
    let found = keeping.side(path);
    let wanted = found.is_some() || (consent.history == Some(true) && !keeping.declines(path));
    if !wanted {
        let outcome = files::save(file, path, sheet, consent, watch)?;
        return Ok(Saved { outcome, trouble: None });
    }

    // 保存すると変更の追跡は数え直しになるので、先に取り出す。
    let same = file.path().is_some_and(|current| same_file(current, path));
    let (mut structures, mut entries) = (Vec::new(), Vec::new());
    let sheets = file.base_sheets().to_vec();
    let (side, mut trouble) = match found.map_or_else(|| Side::create(path), Ok) {
        Ok(side) => {
            let kept = keep_existing(&side, path);
            (Some(side), kept.err())
        }
        Err(error) => (None, Some(error)),
    };
    if same && side.is_some() {
        if file.is_traced() {
            structures = file.book.structures();
            entries = file.book.changes().into_iter().map(Entry::from).collect();
        } else if path.exists() {
            match open_like(path, file.csv_style(), watch) {
                Ok(old) => {
                    let label = if file.is_merged() { merge::LABEL } else { "戻す" };
                    entries = diff::compare(&old.book, &file.book, MAX_DIFFERENCES)
                        .into_iter()
                        .map(|found| Entry { label: label.to_owned(), ..Entry::from(found) })
                        .collect();
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => trouble = Some(error),
            }
        }
    }

    let outcome = files::save(file, path, sheet, consent, watch)?;
    if let (SaveOutcome::Saved(_), Some(side)) = (&outcome, side) {
        let kept = (|| {
            let mark = versions::mark_of(path)?;
            let record = Record {
                time: SystemTime::now(),
                user: keeping.user.clone(),
                outside: false,
                structures,
                entries,
                mark,
            };
            let noted = note(&side, &keeping.writer, record, &sheets);
            versions::keep(&side, path, &keeping.user, None)?;
            versions::prune(&side, SystemTime::now())?;
            noted
        })();
        if let Err(error) = kept {
            trouble = Some(error);
        }
    }
    Ok(Saved { outcome, trouble })
}

/// 残すと決めたフォルダに場所を作り、今のファイルを最初の版にする。
pub fn start(path: &Path) -> Result<()> {
    let side = Side::create(path)?;
    keep_existing(&side, path)
}

/// 上書きの前に、まだ版にない内容を残す。
fn keep_existing(side: &Side, path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let known = versions::list(side)?;
    let mark = versions::mark_of(path)?;
    if !known.iter().any(|version| version.mark == mark) {
        let user = if known.is_empty() { ORIGINAL } else { OUTSIDE };
        versions::keep(side, path, user, None)?;
    }
    Ok(())
}

/// 1回分の変更を追記する。多いときは分ける。変更がなければ書かない。
fn note(side: &Side, writer: &str, record: Record, sheets: &[String]) -> Result<()> {
    let Record { time, user, outside, mut structures, entries, mark } = record;
    let mut entries = entries.into_iter().peekable();
    let mut first = true;
    while entries.peek().is_some() || !structures.is_empty() {
        let (mut part, mut bytes) = (Vec::new(), 0);
        while part.len() < RECORD_CELLS
            && bytes < RECORD_BYTES
            && let Some(entry) = entries.next()
        {
            bytes += weight(&entry.before) + weight(&entry.after);
            part.push(entry);
        }
        let record = Record {
            time,
            user: user.clone(),
            outside,
            structures: std::mem::take(&mut structures),
            entries: part,
            mark,
        };
        let sheets = if std::mem::take(&mut first) { sheets } else { &[] };
        journal::append_with_sheets(side, writer, &record, sheets)?;
    }
    Ok(())
}

fn weight(cell: &Cell) -> usize {
    match &cell.content {
        Content::Text(text) | Content::Formula(text) => text.len(),
        Content::Kept(kept) => kept.text.len() + kept.reason.len(),
        _ => 0,
    }
}

/// 前に保存した後に、ほかのアプリが変えていれば、その違いを履歴と版に残す。
/// 残したら `true`。
pub fn note_outside(path: &Path, keeping: &Keeping, watch: &Watch) -> Result<bool> {
    let Some(side) = keeping.side(path) else { return Ok(false) };
    let known = versions::list(&side)?;
    let mark = versions::mark_of(path)?;
    if known.is_empty() || known.iter().any(|version| version.mark == mark) {
        return Ok(false);
    }
    let journal = Journal::read(&side)?;
    if journal.knows(mark) {
        return Ok(false);
    }
    // 版へ戻す前に残した、保存していない内容とは比べない。
    let base = known.iter().find(|version| journal.knows(version.mark)).unwrap_or(&known[0]);
    let old = open_version(&side, base, path, None, watch)?;
    let new = Document::open(path, CsvChoice::default(), watch)?;
    let entries =
        diff::compare(&old.book, &new.book, MAX_DIFFERENCES).into_iter().map(Entry::from).collect();
    let record = Record {
        time: std::fs::metadata(path)
            .and_then(|data| data.modified())
            .ok()
            .filter(|time| *time > base.time)
            .unwrap_or_else(SystemTime::now),
        user: OUTSIDE.to_owned(),
        outside: true,
        structures: Vec::new(),
        entries,
        mark,
    };
    note(&side, &keeping.writer, record, &[])?;
    versions::keep(&side, path, OUTSIDE, None)?;
    Ok(true)
}

/// 版の中身を開く。`path` は、元のファイルの場所。
pub fn open_version(
    side: &Side,
    version: &Version,
    path: &Path,
    like: Option<&CsvStyle>,
    watch: &Watch,
) -> Result<Document> {
    let scratch = Scratch::new(path)?;
    versions::copy_to(side, version, &scratch.file)?;
    open_like(&scratch.file, like, watch)
}

/// CSV の読み方がはっきりしないときは、今のブックの読み方 `like` に合わせて開く。
/// UTF-8 とわかったものと、別の区切りで書いてあるものは、判定した読み方のままにする。
fn open_like(path: &Path, like: Option<&CsvStyle>, watch: &Watch) -> Result<Document> {
    let found = Document::open(path, CsvChoice::default(), watch)?;
    let (Some(like), Some(style)) = (like, found.csv_style()) else { return Ok(found) };
    let charset =
        if style.charset.name().starts_with("UTF") { style.charset } else { like.charset };
    if charset == style.charset && like.separator == style.separator {
        return Ok(found);
    }
    let choice = CsvChoice { charset: Some(charset), separator: Some(like.separator) };
    let other = Document::open(path, choice, watch)?;
    if other.book.size(0).1 >= found.book.size(0).1 {
        return Ok(other);
    }
    let choice = CsvChoice { charset: Some(charset), separator: Some(style.separator) };
    Document::open(path, choice, watch)
}

/// 版と、今の表の違い。
pub fn compare_version(
    file: &Document,
    side: &Side,
    version: &Version,
    path: &Path,
    watch: &Watch,
) -> Result<Vec<Difference>> {
    let old = open_version(side, version, path, file.csv_style(), watch)?;
    Ok(diff::compare(&old.book, &file.book, MAX_DIFFERENCES))
}

/// 2つの版の違い。
pub fn compare_versions(
    side: &Side,
    old: &Version,
    new: &Version,
    path: &Path,
    like: Option<&CsvStyle>,
    watch: &Watch,
) -> Result<Vec<Difference>> {
    let (old, new) =
        (open_version(side, old, path, like, watch)?, open_version(side, new, path, like, watch)?);
    Ok(diff::compare(&old.book, &new.book, MAX_DIFFERENCES))
}

/// 版の中身を、今のブックの保存していない内容として開く。ファイルは書き換えない。
/// 今の内容は、先に版として残す。残せなければ、戻さない。
pub fn go_back(
    file: &Document,
    sheet: usize,
    side: &Side,
    version: &Version,
    user: &str,
    watch: &Watch,
) -> Result<Document> {
    let path = file.path().ok_or(Error::Unsupported("保存していないブックには、版がありません"))?;
    keep_existing(side, path)?;
    if file.is_changed() {
        // CSV の版には値しか残らない。残せないものがあれば、消える前に断る。
        keep_unsaved(file, path, sheet, side, user, BEFORE_RETURN, watch)?;
    }
    Ok(open_version(side, version, path, file.csv_style(), watch)?.standing_in(file))
}

/// 使い終わったら消える、一時フォルダの中の1つのファイル。
/// CSV はファイルの名前がシートの名前になるので、元と同じ名前にする。
struct Scratch {
    folder: PathBuf,
    file: PathBuf,
}

impl Scratch {
    fn new(like: &Path) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name =
            like.file_name().ok_or(Error::Unsupported("ファイルの名前が正しくありません"))?;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let unique = versions::local_secs(SystemTime::now());
        let folder = std::env::temp_dir()
            .join(format!("RustCrispSheet-{}-{unique}-{number}", std::process::id()));
        std::fs::create_dir(&folder)?;
        Ok(Self { file: folder.join(name), folder })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
        let _ = std::fs::remove_dir(&self.folder);
    }
}

#[cfg(test)]
mod tests {
    use rust_crisp_sheet_core::{Pos, Value};

    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("te-history-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn keeping() -> Keeping {
        Keeping { user: "山田".to_owned(), writer: "山田@PC".to_owned(), declined: Vec::new() }
    }

    #[test]
    fn a_failure_inside_the_thread_is_reported() {
        assert_eq!(with_room(|| Ok(1)).unwrap(), 1);
        assert!(with_room(|| -> Result<()> { panic!("試験") }).is_err());
    }

    fn put(file: &mut Document, at: (u32, u32), text: &str) {
        file.book.type_text(0, Pos::new(at.0, at.1), text).unwrap();
    }

    fn open(path: &Path) -> Document {
        Document::open(path, CsvChoice::default(), &Watch::default()).unwrap()
    }

    fn save_with(
        file: &mut Document,
        path: &Path,
        history: Option<bool>,
        who: &Keeping,
    ) -> SaveOutcome {
        let consent = SaveConsent { history, ..SaveConsent::default() };
        let watch = Watch::default();
        let saved = save(file, path, 0, &consent, who, &watch, &mut Taken::default()).unwrap();
        assert!(saved.trouble.is_none(), "{:?}", saved.trouble);
        saved.outcome
    }

    #[test]
    fn saving_keeps_changes_and_versions_after_asking_once() {
        let folder = Folder::new("save");
        for name in ["表.csv", "表.xlsx"] {
            let path = folder.0.join(name);
            let who = keeping();
            let mut file = Document::new();
            put(&mut file, (1, 1), "1");
            if name.ends_with("csv") {
                let asked = save_with(&mut file, &path, None, &who);
                assert_eq!(asked, SaveOutcome::Ask(SaveQuestion::History));
                assert!(!path.exists() && Side::find(&path).is_none());
            }
            assert!(matches!(save_with(&mut file, &path, Some(true), &who), SaveOutcome::Saved(_)));
            let side = Side::find(&path).unwrap();
            // 新しいファイルは、版だけを残す。
            assert_eq!(versions::list(&side).unwrap().len(), 1);
            assert!(Journal::read(&side).unwrap().records.is_empty());

            put(&mut file, (1, 1), "2");
            put(&mut file, (2, 1), "3");
            assert!(matches!(save_with(&mut file, &path, None, &who), SaveOutcome::Saved(_)));
            let journal = Journal::read(&side).unwrap();
            assert_eq!(journal.records.len(), 1);
            assert_eq!(journal.records[0].entries.len(), 2);
            assert_eq!(journal.records[0].user, "山田");
            assert_eq!(versions::list(&side).unwrap().len(), 2);
            assert!(file.book.changes().is_empty());
            // 変えずに保存しても、増えない。
            save_with(&mut file, &path, None, &who);
            assert_eq!(Journal::read(&side).unwrap().records.len(), 1);
            assert!(!note_outside(&path, &who, &Watch::default()).unwrap());
        }
    }

    #[test]
    fn declined_folders_are_left_alone() {
        let folder = Folder::new("decline");
        let path = folder.0.join("a.csv");
        let mut file = Document::new();
        put(&mut file, (1, 1), "1");
        save_with(&mut file, &path, Some(false), &keeping());
        assert!(path.exists() && Side::find(&path).is_none());
        let who = Keeping { declined: vec![folder.0.clone()], ..keeping() };
        put(&mut file, (1, 1), "2");
        assert!(matches!(save_with(&mut file, &path, None, &who), SaveOutcome::Saved(_)));
        assert!(Side::find(&path).is_none());
    }

    #[test]
    fn a_failed_save_keeps_the_changes() {
        let folder = Folder::new("fail");
        let path = folder.0.join("a.csv");
        std::fs::write(&path, "1\r\n").unwrap();
        let mut file = open(&path);
        put(&mut file, (1, 1), "2");
        let watch = Watch::default();
        watch.cancel();
        let consent = SaveConsent { history: Some(true), ..SaveConsent::default() };
        let mut taken = Taken::default();
        assert!(save(&mut file, &path, 0, &consent, &keeping(), &watch, &mut taken).is_err());
        assert_eq!(file.book.changes().len(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"1\r\n");
        assert!(Journal::read(&Side::find(&path).unwrap()).unwrap().records.is_empty());
    }

    #[test]
    fn changes_made_elsewhere_are_noted_once() {
        let folder = Folder::new("outside");
        let path = folder.0.join("a.csv");
        std::fs::write(&path, "a,1\r\nb,2\r\n").unwrap();
        let who = keeping();
        let mut file = open(&path);
        put(&mut file, (1, 2), "5");
        save_with(&mut file, &path, Some(true), &who);
        std::fs::write(&path, "a,5\r\nb,9\r\n").unwrap();
        assert!(note_outside(&path, &who, &Watch::default()).unwrap());
        assert!(!note_outside(&path, &who, &Watch::default()).unwrap());
        let side = Side::find(&path).unwrap();
        let journal = Journal::read(&side).unwrap();
        assert_eq!(journal.records.len(), 2);
        let last = &journal.records[1];
        assert!(last.outside && last.user == OUTSIDE);
        assert_eq!(last.entries.len(), 1);
        assert_eq!(last.entries[0].at, Pos::new(2, 2));
        // はじめの内容、保存した内容、ほかのアプリの内容。
        let users: Vec<_> =
            versions::list(&side).unwrap().into_iter().map(|version| version.user).collect();
        assert_eq!(users, [OUTSIDE, "山田", ORIGINAL]);
    }

    #[test]
    fn going_back_keeps_the_unsaved_content_and_the_file() {
        let folder = Folder::new("back");
        let path = folder.0.join("a.csv");
        std::fs::write(&path, "1\r\n").unwrap();
        let (who, watch) = (keeping(), Watch::default());
        let mut file = open(&path);
        put(&mut file, (1, 1), "2");
        save_with(&mut file, &path, Some(true), &who);
        put(&mut file, (1, 1), "3");

        let side = Side::find(&path).unwrap();
        let first = versions::list(&side).unwrap().pop().unwrap();
        let found = compare_version(&file, &side, &first, &path, &watch).unwrap();
        assert_eq!(found.len(), 1);
        let second = versions::list(&side).unwrap().remove(0);
        let found = compare_versions(&side, &first, &second, &path, None, &watch).unwrap();
        assert_eq!(found[0].after.content, Content::Number(2.));
        let mut old = go_back(&file, 0, &side, &first, "山田", &watch).unwrap();
        assert_eq!(old.book.value(0, Pos::new(1, 1)), Value::Number(1.));
        assert!(old.is_changed());
        assert_eq!(old.path(), Some(path.as_path()));
        assert_eq!(std::fs::read(&path).unwrap(), b"2\r\n");
        let all = versions::list(&side).unwrap();
        assert_eq!((all.len(), all[0].name.as_deref()), (3, Some(BEFORE_RETURN)));
        let kept = open_version(&side, &all[0], &path, None, &watch).unwrap();
        assert_eq!(kept.book.value(0, Pos::new(1, 1)), Value::Number(3.));

        // 戻した後の保存も、前のファイルとの違いとして残る。
        save_with(&mut old, &path, None, &who);
        assert_eq!(std::fs::read(&path).unwrap(), b"1\r\n");
        let journal = Journal::read(&side).unwrap();
        let last = journal.records.last().unwrap();
        assert_eq!(last.entries.len(), 1);
        assert_eq!(last.entries[0].before.content, Content::Number(2.));
        assert_eq!(last.entries[0].after.content, Content::Number(1.));
    }

    #[test]
    fn large_changes_are_split_and_read_back() {
        let folder = Folder::new("large");
        let path = folder.0.join("a.csv");
        std::fs::write(&path, "x\r\n").unwrap();
        let side = Side::create(&path).unwrap();
        let entry = |row| Entry {
            sheet: "a".to_owned(),
            at: Pos::new(row, 1),
            gone: false,
            before: Cell::default(),
            after: Content::Text("長い文字".repeat(100)).into(),
            label: "貼り付け".to_owned(),
        };
        let record = Record {
            time: SystemTime::now(),
            user: "山田".to_owned(),
            outside: false,
            structures: Vec::new(),
            entries: (1..=20_000).map(entry).collect(),
            mark: 7,
        };
        note(&side, "w", record, &[]).unwrap();
        let journal = Journal::read(&side).unwrap();
        assert!(journal.records.len() > 1);
        assert_eq!(journal.records.iter().map(|r| r.entries.len()).sum::<usize>(), 20_000);
    }

    #[test]
    fn going_back_never_drops_what_a_csv_cannot_hold() {
        let folder = Folder::new("losses");
        let path = folder.0.join("a.csv");
        std::fs::write(&path, "1\r\n").unwrap();
        let (who, watch) = (keeping(), Watch::default());
        let mut file = open(&path);
        put(&mut file, (1, 1), "2");
        save_with(&mut file, &path, Some(true), &who);
        let side = Side::find(&path).unwrap();
        let all = versions::list(&side).unwrap();
        let named = versions::rename(&side, &all[0], Some("提出版")).unwrap();
        put(&mut file, (1, 2), "=A1*2");
        assert!(go_back(&file, 0, &side, &all[1], "山田", &watch).is_err());
        assert!(file.book.formula(0, Pos::new(1, 2)).is_some());
        // 中身が同じでも、付けた名前は残る。
        versions::keep(&side, &path, "山田", Some(BEFORE_RETURN)).unwrap();
        let all = versions::list(&side).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all.contains(&named));
    }

    fn save_as(
        file: &mut Document,
        path: &Path,
        user: &str,
        picks: Vec<(merge::Conflict, merge::Pick)>,
    ) -> (SaveOutcome, Taken) {
        let who = Keeping { user: user.to_owned(), writer: format!("{user}@PC"), ..keeping() };
        let consent = SaveConsent { picks, history: Some(true), ..SaveConsent::default() };
        let mut taken = Taken::default();
        let saved = save(file, path, 0, &consent, &who, &Watch::default(), &mut taken).unwrap();
        assert!(saved.trouble.is_none(), "{:?}", saved.trouble);
        (saved.outcome, taken)
    }

    /// 同じファイルを、2人が開いたところ。
    fn two_people(path: &Path) -> (Document, Document) {
        let mut file = Document::new();
        for row in 1..=4 {
            put(&mut file, (row, 1), &format!("{row}"));
            put(&mut file, (row, 2), &format!("品目{row}"));
        }
        save_as(&mut file, path, "佐藤", Vec::new());
        (open(path), open(path))
    }

    #[test]
    fn two_people_can_save_the_same_file() {
        let folder = Folder::new("together");
        for name in ["表.csv", "表.xlsx"] {
            let path = folder.0.join(name);
            let (mut mine, mut theirs) = two_people(&path);
            put(&mut theirs, (1, 1), "相手");
            save_as(&mut theirs, &path, "鈴木", Vec::new());
            put(&mut mine, (3, 2), "自分");
            let (saved, taken) = save_as(&mut mine, &path, "山田", Vec::new());
            assert!(matches!(saved, SaveOutcome::Saved(_)), "{saved:?}");
            assert_eq!((taken.any, taken.count), (true, 1));
            for file in [&open(&path), &mine] {
                assert_eq!(file.book.value(0, Pos::new(1, 1)), Value::Text("相手".into()));
                assert_eq!(file.book.value(0, Pos::new(3, 2)), Value::Text("自分".into()));
            }
            // だれの変更かは、混ざらない。
            let side = Side::find(&path).unwrap();
            let journal = Journal::read(&side).unwrap();
            let who = |user: &str| {
                let records = journal.records.iter().filter(|record| record.user == user);
                records.flat_map(|record| record.entries.iter().map(|e| e.at)).collect::<Vec<_>>()
            };
            assert_eq!(who("鈴木"), [Pos::new(1, 1)], "{name}");
            assert_eq!(who("山田"), [Pos::new(3, 2)], "{name}");
            assert!(journal.records.iter().all(|record| !record.outside), "{name}");
        }
    }

    #[test]
    fn the_same_cell_is_asked_about_before_anything_is_written() {
        let folder = Folder::new("conflict");
        for name in ["表.csv", "表.xlsx"] {
            for (pick, expected) in [(merge::Pick::Mine, "自分"), (merge::Pick::Theirs, "相手")]
            {
                let path = folder.0.join(name);
                let (mut mine, mut theirs) = two_people(&path);
                put(&mut theirs, (2, 2), "相手");
                save_as(&mut theirs, &path, "鈴木", Vec::new());
                put(&mut mine, (2, 2), "自分");
                let before = std::fs::read(&path).unwrap();
                let (asked, taken) = save_as(&mut mine, &path, "山田", Vec::new());
                let SaveOutcome::Ask(SaveQuestion::Conflicts(all)) = asked else {
                    panic!("{asked:?}")
                };
                assert_eq!((all.len(), all[0].at), (1, Some(Pos::new(2, 2))));
                assert!(!taken.any && std::fs::read(&path).unwrap() == before);
                let picks = all.into_iter().map(|conflict| (conflict, pick)).collect();
                let (saved, _) = save_as(&mut mine, &path, "山田", picks);
                assert!(matches!(saved, SaveOutcome::Saved(_)), "{saved:?}");
                let value = open(&path).book.value(0, Pos::new(2, 2));
                assert_eq!(value, Value::Text(expected.into()));
            }
        }
    }

    #[test]
    fn what_cannot_be_merged_is_kept_as_a_version() {
        let folder = Folder::new("refused");
        let path = folder.0.join("表.csv");
        let (mut mine, mut theirs) = two_people(&path);
        theirs.book.insert(0, rust_crisp_sheet_core::Axis::Rows, 2, 1).unwrap();
        put(&mut theirs, (2, 2), "足した行");
        save_as(&mut theirs, &path, "鈴木", Vec::new());
        mine.book.insert(0, rust_crisp_sheet_core::Axis::Rows, 4, 1).unwrap();
        put(&mut mine, (4, 2), "自分の行");
        let before = std::fs::read(&path).unwrap();
        let (asked, taken) = save_as(&mut mine, &path, "山田", Vec::new());
        let SaveOutcome::Ask(SaveQuestion::CannotMerge { kept, theirs, .. }) = asked else {
            panic!("{asked:?}")
        };
        assert!(kept && !theirs.is_empty() && !taken.any);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(mine.book.value(0, Pos::new(4, 2)), Value::Text("自分の行".into()));
        let side = Side::find(&path).unwrap();
        let all = versions::list(&side).unwrap();
        let version = all.iter().find(|v| v.name.as_deref() == Some(UNMERGED)).unwrap();
        let old = open_version(&side, version, &path, mine.csv_style(), &Watch::default()).unwrap();
        assert_eq!(old.book.value(0, Pos::new(4, 2)), Value::Text("自分の行".into()));
    }

    #[test]
    fn versions_are_read_like_the_open_file() {
        let folder = Folder::new("like");
        let path = folder.0.join("a.csv");
        std::fs::write(&path, "a;b\r\n1;2\r\n").unwrap();
        let watch = Watch::default();
        let choice = CsvChoice { separator: Some(';'), ..CsvChoice::default() };
        let file = Document::open(&path, choice, &watch).unwrap();
        let old = open_like(&path, file.csv_style(), &watch).unwrap();
        assert_eq!(old.book.value(0, Pos::new(2, 2)), Value::Number(2.));
        // 前はコンマで書いていた版。
        std::fs::write(&path, "a,b\r\n1,3\r\n").unwrap();
        let old = open_like(&path, file.csv_style(), &watch).unwrap();
        assert_eq!(old.book.value(0, Pos::new(2, 2)), Value::Number(3.));
    }
}
