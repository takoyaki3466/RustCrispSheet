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

use table_editor_core::{Book, Content, SheetExtras};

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

/// 開いているファイルと、その内容。
pub struct Document {
    pub book: Book,
    pub(crate) path: Option<PathBuf>,
    pub(crate) stamp: Option<Stamp>,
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
    base_sheets: Vec<String>,
    /// `Book::changes` が、元のファイルからの変更をすべて持つか。
    traced: bool,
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
            saved: Some(book.revision()),
            book,
            path: None,
            stamp: None,
            template: None,
            csv: None,
            source: None,
            notes: Vec::new(),
        }
    }

    pub fn open(path: &Path, choice: CsvChoice, watch: &Watch) -> Result<Self> {
        let kind = Kind::of(path)?;
        let length = fs::metadata(path)?.len();
        if length > MAX_FILE {
            return Err(Error::TooBig("ファイルは 2 GB まで"));
        }
        let stamp = Stamp::of(path)?;
        let bytes = fs::read(path)?;
        let mut document = if kind.is_text() {
            let name = sheet_name(path);
            let loaded = csv::read(&bytes, &name, kind.separator(), choice, watch)?;
            let mut document = Self::from_book(loaded.book);
            document.source = csv::Source::new(Arc::new(bytes), &loaded.style, 0);
            document.csv = Some(loaded.style);
            document.notes = loaded.notes;
            document
        } else {
            let opened = xlsx::open(bytes.into(), watch)?;
            let mut document = Self::from_book(opened.book);
            document.template = Some(opened.template);
            document.notes = opened.notes;
            document
        };
        document.path = Some(path.to_owned());
        document.stamp = Some(stamp);
        Ok(document)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 元のファイルから切り離し、名前のないブックにする。次の保存で場所を選ぶ。
    pub fn detach(&mut self) {
        self.path = None;
        self.stamp = None;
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

    /// `current` のファイルの、保存していない内容になる。版へ戻すときに使う。
    pub fn standing_in(mut self, current: &Self) -> Self {
        self.path.clone_from(&current.path);
        self.stamp = current.stamp;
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
        Ok(data.modified().ok() != old.modified && Stamp::of(path)?.hash != old.hash)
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
        let written = self.put(path, sheet, style.as_ref(), guard, watch)?;
        // 保存はもう済んでいる。印を取れなくても、失敗にはしない。
        self.stamp = Stamp::of(path).ok();
        self.path = Some(path.to_owned());
        self.source =
            style.as_ref().and_then(|style| csv::Source::new(Arc::new(written), style, sheet));
        if style.is_some() {
            self.csv = style;
        }
        self.saved = Some(self.book.revision());
        // 変更の追跡（N5）と、CSV の列の対応は、保存した所から数え直す。
        self.book.clear_changes();
        self.base_sheets = self.book.sheet_names().map(str::to_owned).collect();
        self.traced = true;
        Ok(())
    }

    /// 内容を `path` に書く。CSV なら、書いたバイト列を返す。
    fn put(
        &self,
        path: &Path,
        sheet: usize,
        style: Option<&CsvStyle>,
        guard: bool,
        watch: &Watch,
    ) -> Result<Vec<u8>> {
        let source = style.and_then(|style| {
            self.source.as_ref().filter(|source| source.fits(&self.book, sheet, style))
        });
        let mut written = Vec::new();
        replace(path, |file| {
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
            if guard && self.changed_outside()? {
                return Err(Error::ChangedOutside);
            }
            Ok(())
        })?;
        Ok(written)
    }

    pub(crate) fn write_backup<W: Write + Seek>(&self, out: W, watch: &Watch) -> Result<W> {
        self.with_template(|template| xlsx::save_backup(&self.book, template, out, watch))
    }

    fn with_template<T>(&self, write: impl FnOnce(&Template) -> Result<T>) -> Result<T> {
        match &self.template {
            Some(template) => write(template),
            None => write(&Template::blank(self.book.first_names())?),
        }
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
        let name = format!("~{}.{}-{number}.tmp", name.to_string_lossy(), std::process::id());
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
    let length = file.metadata()?.len();
    drop(file);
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
    Ok(())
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
        // 対応していない場所（一部のネットワークなど）では、普通の置き換えを使う。
        Err(_) => fs::rename(from, to),
    }
}

#[cfg(not(windows))]
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}
