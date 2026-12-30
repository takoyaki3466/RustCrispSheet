//! ファイルを開く・保存する（P3）。
//!
//! 元のファイルを変えるのは、保存したときだけ。書き込みは同じフォルダの一時ファイルに行い、
//! 最後まで書けたことを確かめてから置き換える。

use std::fs::{self, File};
use std::hash::Hasher;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use rust_crisp_sheet_core::{Book, Content, SheetExtras};

use crate::csv::{self, CsvChoice, CsvStyle};
use crate::error::{Error, Result, Watch};
use crate::xlsx::{self, Template};

/// 読むファイルの大きさの上限。
pub(crate) const MAX_FILE: u64 = 2 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Xlsx,
    /// マクロを含む xlsx。マクロは実行しないが、そのまま残す。
    Xlsm,
    Csv,
    Tsv,
}

impl Kind {
    pub fn of(path: &Path) -> Result<Self> {
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        Ok(match extension.to_ascii_lowercase().as_str() {
            "xlsx" => Kind::Xlsx,
            "xlsm" => Kind::Xlsm,
            "csv" | "txt" => Kind::Csv,
            "tsv" | "tab" => Kind::Tsv,
            _ => {
                return Err(Error::Unsupported(
                    "対応していない種類のファイルです。.xlsx・.xlsm・.csv・.tsv を使えます",
                ));
            }
        })
    }

    pub fn is_text(self) -> bool {
        matches!(self, Kind::Csv | Kind::Tsv)
    }

    fn separator(self) -> char {
        if self == Kind::Tsv { '\t' } else { ',' }
    }
}

/// ファイルが変わったかを調べるための印。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stamp {
    pub modified: Option<SystemTime>,
    pub length: u64,
    pub hash: u64,
}

impl Stamp {
    /// 読んだ、または書いた中身の印。
    pub(crate) fn of_bytes(bytes: &[u8], modified: Option<SystemTime>) -> Self {
        let mut hasher = std::hash::DefaultHasher::new();
        hasher.write(bytes);
        Self { modified, length: bytes.len() as u64, hash: hasher.finish() }
    }

    fn of(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let data = file.metadata()?;
        let mut reader = BufReader::with_capacity(1 << 16, file);
        let mut hasher = std::hash::DefaultHasher::new();
        let mut buffer = vec![0; 1 << 16];
        loop {
            let length = reader.read(&mut buffer)?;
            if length == 0 {
                break;
            }
            hasher.write(&buffer[..length]);
        }
        Ok(Self { modified: data.modified().ok(), length: data.len(), hash: hasher.finish() })
    }
}

/// 最後に開いた（または保存した）ときの、ファイルの中身。保存のときの統合で比べる元にする（N7）。
#[derive(Clone)]
pub(crate) enum Origin {
    Text(Arc<Vec<u8>>),
    Zip(xlsx::Bytes),
}

/// 開いているファイルと、その内容。
pub struct Document {
    pub book: Book,
    pub(crate) path: Option<PathBuf>,
    pub(crate) stamp: Option<Stamp>,
    pub(crate) origin: Option<Origin>,
    /// xlsx の元のファイル。
    template: Option<Template>,
    /// CSV の書き方。
    pub(crate) csv: Option<CsvStyle>,
    /// CSV の、最後に開いた（または保存した）ときのバイト列。
    pub(crate) source: Option<csv::Source>,
    /// 開いたときに、利用者へ知らせること。
    pub notes: Vec<String>,
    /// 最後に保存したときの、ブックの番号。控えから戻したものは `None`。
    pub(crate) saved: Option<u64>,
    /// 開いた（または保存した）ときの、シートの名前。変更の追跡はここから始まる。
    pub(crate) base_sheets: Vec<String>,
    /// `Book::changes` が、元のファイルからの変更をすべて持つか。
    pub(crate) traced: bool,
    /// ほかの人の変更を取り込んだ後、まだ保存していない。
    pub(crate) merged: bool,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        Self::from_book(Book::new())
    }

    fn from_book(book: Book) -> Self {
        Self {
            base_sheets: book.sheet_names().map(str::to_owned).collect(),
            traced: true,
            merged: false,
            saved: Some(book.revision()),
            book,
            path: None,
            stamp: None,
            origin: None,
            template: None,
            csv: None,
            source: None,
            notes: Vec::new(),
        }
    }

    pub fn open(path: &Path, choice: CsvChoice, watch: &Watch) -> Result<Self> {
        let kind = Kind::of(path)?;
        let (bytes, modified) = read_file(path)?;
        let stamp = Stamp::of_bytes(&bytes, modified);
        let origin =
            if kind.is_text() { Origin::Text(Arc::new(bytes)) } else { Origin::Zip(bytes.into()) };
        let mut document = Self::read(path, origin, choice, watch)?;
        document.stamp = Some(stamp);
        Ok(document)
    }

    /// `path` にあった中身 `origin` を読む。
    pub(crate) fn read(
        path: &Path,
        origin: Origin,
        choice: CsvChoice,
        watch: &Watch,
    ) -> Result<Self> {
        let mut document = match &origin {
            Origin::Text(bytes) => {
                let separator = Kind::of(path)?.separator();
                let loaded = csv::read(bytes, &sheet_name(path), separator, choice, watch)?;
                let mut document = Self::from_book(loaded.book);
                document.source = csv::Source::new(bytes.clone(), &loaded.style, 0);
                document.csv = Some(loaded.style);
                document.notes = loaded.notes;
                document
            }
            Origin::Zip(bytes) => {
                let opened = xlsx::open(bytes.clone(), watch)?;
                let mut document = Self::from_book(opened.book);
                document.template = Some(opened.template);
                document.notes = opened.notes;
                document
            }
        };
        document.path = Some(path.to_owned());
        document.origin = Some(origin);
        Ok(document)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 元のファイルから切り離し、名前のないブックにする。次の保存で場所を選ぶ。
    pub fn detach(&mut self) {
        self.path = None;
        self.stamp = None;
        self.origin = None;
        self.saved = None;
    }

    /// 開いた（または保存した）ときの、シートの名前。
    pub fn base_sheets(&self) -> &[String] {
        &self.base_sheets
    }

    /// 元のファイルからの変更を、すべて追えているか。
    /// 控えや版から戻したブックは追えないので、元のファイルと比べる。
    pub fn is_traced(&self) -> bool {
        self.traced
    }

    /// 保存していない内容に、ほかの人の変更を取り込んだものがあるか。
    pub fn is_merged(&self) -> bool {
        self.merged
    }

    /// `current` のファイルの、保存していない内容になる。版へ戻すときに使う。
    pub fn standing_in(mut self, current: &Self) -> Self {
        self.path.clone_from(&current.path);
        self.stamp = current.stamp;
        self.origin.clone_from(&current.origin);
        self.csv.clone_from(&current.csv);
        self.source.clone_from(&current.source);
        self.saved = None;
        self.traced = false;
        self
    }

    /// 今の内容の写しを、`path` に書く。開いているファイルと、変更の有無はそのまま。
    pub fn write_copy(&self, path: &Path, sheet: usize, watch: &Watch) -> Result<()> {
        let style = match Kind::of(path)? {
            kind if kind.is_text() => {
                Some(self.csv.clone().unwrap_or_else(|| CsvStyle::new(kind.separator())))
            }
            _ => None,
        };
        self.put(path, sheet, style.as_ref(), false, watch).map(drop)
    }

    /// CSV として開いたファイルの書き方。
    pub fn csv_style(&self) -> Option<&CsvStyle> {
        self.csv.as_ref()
    }

    /// 保存していない変更があるか。
    pub fn is_changed(&self) -> bool {
        self.saved != Some(self.book.revision())
    }

    /// 開いた後（または保存した後）に、ほかで変更されたか。消されていれば `true`。
    pub fn changed_outside(&self) -> Result<bool> {
        self.differs_from_disk(false)
    }

    /// `strict` なら、大きさと日時が同じでも、中身まで比べる。
    fn differs_from_disk(&self, strict: bool) -> Result<bool> {
        let (Some(path), Some(old)) = (&self.path, &self.stamp) else { return Ok(false) };
        let data = match fs::metadata(path) {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error.into()),
        };
        if data.len() != old.length {
            return Ok(true);
        }
        // 日時だけが変わったのなら、中身を比べる。
        Ok((strict || data.modified().ok() != old.modified) && Stamp::of(path)?.hash != old.hash)
    }

    /// `path` に保存すると失われるもの。空なら、すべて残る。
    pub fn losses(&self, path: &Path) -> Result<Vec<String>> {
        let kind = Kind::of(path)?;
        let sheets = self.book.sheet_names().count();
        if !kind.is_text() {
            let mut lost = self.template.as_ref().map_or(Ok(Vec::new()), Template::losses)?;
            lost.extend(self.template.iter().flat_map(|template| template.unwritable(&self.book)));
            return Ok(lost);
        }
        let mut lost = Vec::new();
        if sheets > 1 {
            lost.push(format!("選んでいるシート以外の{}枚のシート", sheets - 1));
        }
        if (0..sheets).any(|sheet| {
            self.book.formulas(sheet).next().is_some() || self.book.kept(sheet).next().is_some()
        }) {
            lost.push("数式（結果の値だけが残ります）".to_owned());
        }
        if self.template.is_some() || self.is_decorated() {
            lost.push("書式・グラフ・条件付き書式など、値以外のすべて".to_owned());
        }
        Ok(lost)
    }

    /// 値のほかに、書式やグラフなどがあるか。見え方だけの、列の幅・行の高さ・セルの折り返しは数えない。
    fn is_decorated(&self) -> bool {
        let plain = |sheet: usize| {
            let extras = self.book.extras(sheet);
            let only_wrap = self.book.has_only_wrap(sheet);
            let style = if only_wrap { Default::default() } else { extras.style.clone() };
            SheetExtras { style, sizes: Default::default(), ..extras.clone() }.is_empty()
        };
        let sheets = self.book.sheet_names().count();
        !self.book.charts().is_empty() || !(0..sheets).all(plain)
    }

    /// 開いたファイルに上書きする。ほかで変更されていれば、書かずに知らせる。
    /// `force` は、そのまま上書きすると利用者が選んだとき。
    pub fn save(&mut self, sheet: usize, force: bool, watch: &Watch) -> Result<()> {
        let path = self.path.clone().ok_or(Error::Unsupported("保存先を選んでください"))?;
        if !force && self.changed_outside()? {
            return Err(Error::ChangedOutside);
        }
        self.write(&path, sheet, !force, watch)
    }

    /// 別の場所に保存し、以後はそのファイルを編集する。
    /// `sheet` は、CSV に書くシート。xlsx では使わない。
    pub fn save_as(&mut self, path: &Path, sheet: usize, watch: &Watch) -> Result<()> {
        self.write(path, sheet, false, watch)
    }

    /// CSV に保存すると、元のファイルから変わる行の数。
    /// CSV でないときと、書き方を変えてすべてを書き直すときは `None`。
    pub fn changed_rows(&self, sheet: usize) -> Option<usize> {
        let (style, source) = (self.csv.as_ref()?, self.source.as_ref()?);
        if !source.fits(&self.book, sheet, style) {
            return None;
        }
        source.changed_rows(&self.book, sheet, style)
    }

    /// CSV の書き方を変える。次の保存から使う。
    pub fn set_csv_style(&mut self, style: CsvStyle) {
        self.csv = Some(style);
        self.saved = None;
    }

    /// `guard` なら、置き換える直前にも、ほかで変更されていないかを確かめる。
    fn write(&mut self, path: &Path, sheet: usize, guard: bool, watch: &Watch) -> Result<()> {
        let kind = Kind::of(path)?;
        let mut style = None;
        if kind.is_text() {
            let wanted = self.csv.clone().unwrap_or_else(|| CsvStyle::new(kind.separator()));
            let separator = match &self.path {
                // 種類を変えて保存するときは、その種類の区切りを使う。
                Some(old) if self.csv.is_some() && Kind::of(old).ok() == Some(kind) => {
                    wanted.separator
                }
                _ if self.path.is_none() && self.csv.is_some() => wanted.separator,
                _ => kind.separator(),
            };
            style = Some(CsvStyle { separator, ..wanted });
        } else {
            self.check_macros(kind)?;
        }
        let (written, modified) = self.put(path, sheet, style.as_ref(), guard, watch)?;
        // 書いた中身から印を取る。直後にほかの人が保存しても、その変更に気づける。
        self.stamp = Some(Stamp::of_bytes(&written, modified));
        self.path = Some(path.to_owned());
        self.source = None;
        self.origin = Some(match &style {
            Some(style) => {
                let written = Arc::new(written);
                self.source = csv::Source::new(written.clone(), style, sheet);
                Origin::Text(written)
            }
            None => Origin::Zip(written.into()),
        });
        if style.is_some() {
            self.csv = style;
        }
        self.saved = Some(self.book.revision());
        // 変更の追跡（N5）と、CSV の列の対応は、保存した所から数え直す。
        self.book.clear_changes();
        self.base_sheets = self.book.sheet_names().map(str::to_owned).collect();
        self.traced = true;
        self.merged = false;
        Ok(())
    }

    /// 内容を `path` に書き、書いたバイト列と日時を返す。
    fn put(
        &self,
        path: &Path,
        sheet: usize,
        style: Option<&CsvStyle>,
        guard: bool,
        watch: &Watch,
    ) -> Result<(Vec<u8>, Option<SystemTime>)> {
        let source = style.and_then(|style| {
            self.source.as_ref().filter(|source| source.fits(&self.book, sheet, style))
        });
        let mut written = Vec::new();
        let write = |mut file: &File| {
            let mut out = BufWriter::with_capacity(1 << 17, file);
            match style {
                Some(style) => {
                    // 次の保存で使うので、書いたものを持っておく。
                    let mut both = Both { file: &mut out, copy: &mut written };
                    match source {
                        Some(source) => source.write(&self.book, sheet, style, &mut both, watch)?,
                        None => csv::write(&self.book, sheet, style, &mut both, watch)?,
                    }
                }
                None => {
                    out = self
                        .with_template(|template| xlsx::save(&self.book, template, out, watch))?;
                }
            }
            out.flush()?;
            drop(out);
            if style.is_none() {
                file.rewind()?;
                file.read_to_end(&mut written)?;
            }
            Ok(())
        };
        // 同じファイルへ同時に保存しても、確かめてから置き換えるまでを1人ずつにする。
        let modified = replace_checked(path, write, || {
            let lock = SaveLock::hold(path)?;
            if guard && self.differs_from_disk(true)? {
                return Err(Error::ChangedOutside);
            }
            Ok(lock)
        })?;
        Ok((written, modified))
    }

    pub(crate) fn write_backup<W: Write + Seek + Send>(&self, out: W, watch: &Watch) -> Result<W> {
        self.with_template(|template| xlsx::save_backup(&self.book, template, out, watch))
    }

    fn with_template<T>(&self, write: impl FnOnce(&Template) -> Result<T>) -> Result<T> {
        match &self.template {
            Some(template) => write(template),
            None => write(&Template::blank(self.book.first_names())?),
        }
    }

    /// マクロの入れ物の中身。マクロがなければ `None`。
    pub fn macros(&self) -> Result<Option<Vec<u8>>> {
        self.template.as_ref().map_or(Ok(None), Template::macros)
    }

    /// 拡張子と中身が合わないファイルを、Excel は開かない。
    fn check_macros(&self, kind: Kind) -> Result<()> {
        let macros = match &self.template {
            Some(template) => template.has_macros()?,
            None => false,
        };
        match (kind, macros) {
            (Kind::Xlsx, true) => Err(Error::Unwritable(
                "マクロを含むファイルです。マクロを残すため、.xlsm で保存してください".to_owned(),
            )),
            (Kind::Xlsm, false) => Err(Error::Unwritable(
                "マクロのないファイルは、.xlsx で保存してください".to_owned(),
            )),
            _ => Ok(()),
        }
    }

    /// 控えの内容から作る。
    pub(crate) fn restored(bytes: Vec<u8>, watch: &Watch) -> Result<Self> {
        let opened = xlsx::open(bytes.into(), watch)?;
        let mut document = Self::from_book(opened.book);
        document.template = Some(opened.template);
        document.notes = opened.notes;
        document.saved = None;
        document.traced = false;
        Ok(document)
    }

    /// 控えを取る値打ちがあるか。
    pub(crate) fn is_worth_keeping(&self) -> bool {
        self.is_changed()
            && (!self.book.is_untouched()
                || self.saved.is_none()
                || (0..self.book.sheet_names().count()).any(|sheet| {
                    let mut any = false;
                    self.book.visit_rows(sheet, |_, cells| {
                        any = cells.iter().any(|used| used.cell.content != Content::Empty);
                        !any
                    });
                    any
                }))
    }
}

/// ファイルに書きながら、写しを取る。
struct Both<'a, W> {
    file: &'a mut W,
    copy: &'a mut Vec<u8>,
}

impl<W: Write> Write for Both<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.file.write(bytes)?;
        self.copy.extend_from_slice(&bytes[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// CSV のシートの名前は、Excel と同じくファイルの名前にする。
fn sheet_name(path: &Path) -> String {
    let stem = path.file_stem().map(|stem| stem.to_string_lossy()).unwrap_or_default();
    let mut name = String::new();
    for c in stem.chars() {
        let c = if matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') { '_' } else { c };
        if name.encode_utf16().count() + c.len_utf16() > 31 {
            break;
        }
        name.push(c);
    }
    let name = name.trim_matches('\'').trim();
    if name.is_empty() { "Sheet1".to_owned() } else { name.to_owned() }
}

/// ファイルの中身と、更新日時。読んでいる間に大きくなっても、上限を超えては読まない。
pub(crate) fn read_file(path: &Path) -> Result<(Vec<u8>, Option<SystemTime>)> {
    let file = File::open(path)?;
    let data = file.metadata()?;
    if data.len() > MAX_FILE {
        return Err(Error::TooBig("ファイルは 2 GB まで"));
    }
    let mut bytes = Vec::with_capacity(data.len() as usize);
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(Error::TooBig("ファイルは 2 GB まで"));
    }
    Ok((bytes, data.modified().ok()))
}

/// 今、このファイルを置き換えられるか。Excel などが開いている間は `false`。
pub fn is_free(path: &Path) -> bool {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // 置き換えに要る DELETE と、読み取りの権限。
        options.access_mode(0x0001_0000 | 0x8000_0000);
    }
    match options.open(path) {
        Ok(_) => true,
        Err(error) => !matches!(error.raw_os_error(), Some(32 | 33)),
    }
}

/// 同じファイルへの保存を、1人ずつにする錠。共有フォルダの上でも効く。
/// 異常終了しても、Windows が消す。
struct SaveLock {
    _file: File,
    #[cfg(not(windows))]
    place: PathBuf,
}

impl SaveLock {
    /// 待つ長さの上限。置き換えだけの間なので、普通はすぐに空く。
    const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

    fn hold(path: &Path) -> Result<Self> {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let name = path.file_name().ok_or(Error::Unsupported("保存先を選んでください"))?;
        let place = path.with_file_name(format!("~{}.lock", name.to_string_lossy()));
        let started = std::time::Instant::now();
        loop {
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                // だれとも共有せず（0）、閉じたら消す（FILE_FLAG_DELETE_ON_CLOSE）。
                options.access_mode(0x4000_0000 | 0x0001_0000);
                options.share_mode(0).custom_flags(0x0400_0000);
            }
            match options.open(&place) {
                Ok(file) => {
                    return Ok(Self {
                        _file: file,
                        #[cfg(not(windows))]
                        place,
                    });
                }
                // 消えかけの錠は、権限のエラー（5）に見える。
                Err(error)
                    if started.elapsed() < Self::PATIENCE
                        && (error.kind() == std::io::ErrorKind::AlreadyExists
                            || matches!(error.raw_os_error(), Some(5 | 32 | 33))) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}

#[cfg(not(windows))]
impl Drop for SaveLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.place);
    }
}

/// 一時ファイル。使い終わる前に失敗したら消す。
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// 一時ファイルに書き、最後まで書けてから `path` と置き換える。
/// 途中で失敗しても、元のファイルは変わらない。
pub(crate) fn replace(path: &Path, write: impl FnOnce(&File) -> Result<()>) -> Result<()> {
    replace_checked(path, write, || Ok(())).map(drop)
}

/// `check` は、書き終わって置き換える直前に呼ぶ。返したものは、置き換えが終わるまで持つ。
/// 置き換えたファイルの更新日時を返す。
fn replace_checked<T>(
    path: &Path,
    write: impl FnOnce(&File) -> Result<()>,
    check: impl FnOnce() -> Result<T>,
) -> Result<Option<SystemTime>> {
    // 別の場所を指すリンクなら、指している先を置き換える。
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    if fs::metadata(path).is_ok_and(|data| data.permissions().readonly()) {
        return Err(Error::ReadOnly);
    }
    let name = path.file_name().ok_or(Error::Unsupported("保存先を選んでください"))?;
    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new("."));
    let mut number = 0;
    let (temporary, file) = loop {
        // ほかのパソコンや、同じアプリの別の処理の一時ファイルと、名前が重ならないようにする。
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos() as u64);
        let id = std::process::id();
        let name = format!("~{}.{id}-{unique:x}-{number}.tmp", name.to_string_lossy());
        let place = folder.join(name);
        match File::options().read(true).write(true).create_new(true).open(&place) {
            Ok(file) => break (Temporary(place), file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && number < 100 => {
                number += 1;
            }
            Err(error) => return Err(error.into()),
        }
    };
    write(&file)?;
    file.sync_all()?;
    let data = file.metadata()?;
    let (length, modified) = (data.len(), data.modified().ok());
    drop(file);
    let _held = check()?;
    // ウイルス対策などが、書いたばかりのファイルを少しの間つかむことがある。待ってやり直す。
    let existed = path.exists();
    let mut tries = 0;
    while let Err(error) = put(&temporary.0, path) {
        tries += 1;
        if tries > 5 || !matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
            // 元のファイルが外れた後で失敗したら、書いた内容まで消さない。
            if existed && !path.exists() {
                let kept = temporary.0.display().to_string();
                std::mem::forget(temporary);
                return Err(Error::Unwritable(format!(
                    "保存の途中で止められました。保存した内容は {kept} に残っています"
                )));
            }
            return Err(error.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100 * tries));
    }
    // 成功と返っても、置き換えが止められていることがある。
    if temporary.0.exists() || fs::metadata(path)?.len() != length {
        return Err(Error::Blocked);
    }
    Ok(modified)
}

/// 権限や作成日時を引き継いで置き換える。
#[cfg(windows)]
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::Storage::FileSystem::{REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW};
    use windows::core::PCWSTR;

    if !to.exists() {
        return fs::rename(from, to);
    }
    let wide = |path: &Path| path.as_os_str().encode_wide().chain([0]).collect::<Vec<u16>>();
    let (old, new) = (wide(to), wide(from));
    // SAFETY: どちらも0で終わる文字列で、呼び出しの間は生きている。
    let done = unsafe {
        ReplaceFileW(
            PCWSTR(old.as_ptr()),
            PCWSTR(new.as_ptr()),
            PCWSTR::null(),
            REPLACEFILE_IGNORE_MERGE_ERRORS,
            None,
            None,
        )
    };
    match done {
        Ok(()) => Ok(()),
        // 下の番号は、ほかの呼び出しで書き換わる前に取り出してある。
        Err(error) if !from.exists() => {
            Err(std::io::Error::from_raw_os_error(error.code().0 & 0xFFFF))
        }
        // Excel などが開いている。普通の置き換えを試すと、権限のエラーに見えてしまう。
        // 1175 は ERROR_UNABLE_TO_REMOVE_REPLACED。
        Err(error) if matches!(error.code().0 & 0xFFFF, 32 | 33 | 1175) && !is_free(to) => {
            Err(std::io::Error::from_raw_os_error(32))
        }
        // 対応していない場所（一部のネットワークなど）では、普通の置き換えを使う。
        Err(_) => fs::rename(from, to),
    }
}

#[cfg(not(windows))]
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}
