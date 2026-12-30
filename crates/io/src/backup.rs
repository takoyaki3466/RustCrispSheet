//! 作業中の控えと、異常終了の後の復元（P3）。
//!
//! 控えは、元のファイルとは別のフォルダに置く。開いている間は印のファイルを掴み続けるので、
//! 掴まれていない控えは、終わり方が正しくなかったものとわかる。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rust_crisp_sheet_core::ColumnKind;

use crate::csv::{CsvStyle, Newline, Source};
use crate::error::{Error, Result, Watch};
use crate::file::{Document, Origin, Stamp, read_file, replace};
use crate::text::Charset;

/// 控えを置くフォルダ。
#[derive(Clone, Debug)]
pub struct Backups {
    folder: PathBuf,
}

/// 開いているブック1つ分の控え。
#[derive(Debug)]
pub struct Slot {
    folder: PathBuf,
    id: String,
    /// 掴んでいる間は、ほかの起動がこの控えに触らない。
    _lock: File,
    /// 控えを取ったときの、ブックの番号。
    written: Option<u64>,
}

/// 復元できる控え。
#[derive(Debug)]
pub struct Found {
    slot: Slot,
    /// 元のファイル。保存したことのないブックなら `None`。
    pub path: Option<PathBuf>,
    pub written: SystemTime,
    details: HashMap<String, String>,
}

impl Backups {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self { folder: folder.into() }
    }

    /// 開いたブックのための場所を取る。まだ何も書かない。
    pub fn start(&self) -> Result<Slot> {
        fs::create_dir_all(&self.folder)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        for number in 0..1000 {
            let id = format!("{now}-{}-{number}", std::process::id());
            // 掴む前の印を、ほかの起動が「残った控え」と見間違えて消さないように、掴んでから名前を付ける。
            let place = self.folder.join(format!("{id}.new"));
            match File::options().write(true).create_new(true).open(&place) {
                Ok(lock) => {
                    lock.try_lock().map_err(std::io::Error::from)?;
                    fs::rename(&place, place.with_extension("lock"))?;
                    return Ok(Slot {
                        folder: self.folder.clone(),
                        id,
                        _lock: lock,
                        written: None,
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::Unwritable("控えの場所を作れませんでした".to_owned()))
    }

    /// 前の起動が残した控え。新しいものから並べる。
    pub fn find(&self) -> Result<Vec<Found>> {
        let entries = match fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry?.path();
            let Some(id) = path.file_name().and_then(|n| n.to_str()?.strip_suffix(".lock")) else {
                continue;
            };
            let Ok(lock) = File::options().write(true).open(&path) else { continue };
            if lock.try_lock().is_err() {
                continue;
            }
            let slot =
                Slot { folder: self.folder.clone(), id: id.to_owned(), _lock: lock, written: None };
            let data = match fs::metadata(slot.place("xlsx")) {
                Ok(data) => data,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // 何も書かないうちに終わったもの。
                    slot.discard()?;
                    continue;
                }
                // 今は読めないだけかもしれない。消さずに、次の機会を待つ。
                Err(_) => continue,
            };
            // 元のファイルの情報がなくても、内容は復元できる。
            let details = fs::read_to_string(slot.place("txt")).unwrap_or_default();
            let details = read_details(&details);
            found.push(Found {
                path: details.get("path").map(PathBuf::from),
                written: data.modified()?,
                details,
                slot,
            });
        }
        found.sort_by_key(|found| std::cmp::Reverse(found.written));
        Ok(found)
    }
}

impl Slot {
    fn place(&self, extension: &str) -> PathBuf {
        self.folder.join(format!("{}.{extension}", self.id))
    }

    /// 前の控えの後に変わっていれば、控えを取る。取ったら `true`。
    /// 保存していない変更がなくなっていれば、前の控えを消す。
    pub fn write(&mut self, document: &Document, watch: &Watch) -> Result<bool> {
        if !document.is_worth_keeping() {
            self.clear()?;
            return Ok(false);
        }
        let revision = document.book.revision();
        if self.written == Some(revision) {
            return Ok(false);
        }
        // 途中で終わっても片方だけが残らないように、内容を先に書く。
        replace(&self.place("xlsx"), |file| {
            document.write_backup(BufWriter::with_capacity(1 << 17, file), watch)?.flush()?;
            Ok(())
        })?;
        replace(&self.place("txt"), |mut file| {
            file.write_all(details(document).as_bytes())?;
            Ok(())
        })?;
        self.written = Some(revision);
        Ok(true)
    }

    /// 控えだけを消す。保存した後に使う。
    pub fn clear(&mut self) -> Result<()> {
        self.written = None;
        for extension in ["txt", "xlsx"] {
            remove(&self.place(extension))?;
        }
        Ok(())
    }

    /// 控えと印を消す。ブックを閉じるときに使う。
    /// 呼ばずに終わると、次の起動で復元できる。
    pub fn discard(mut self) -> Result<()> {
        self.clear()?;
        let place = self.place("lock");
        drop(self);
        remove(&place)
    }
}

impl Found {
    /// 控えの内容を開く。元のファイルは変えない。控えは、返した `Slot` を消すまで残る。
    pub fn open(self, watch: &Watch) -> Result<(Document, Slot)> {
        let mut document = Document::restored(fs::read(self.slot.place("xlsx"))?, watch)?;
        document.path = self.path;
        let get = |key: &str| self.details.get(key).map(String::as_str);
        let number = |key: &str| get(key)?.parse::<u64>().ok();
        if let (Some(length), Some(hash)) = (number("length"), number("hash")) {
            let modified = number("modified").map(|nanos| UNIX_EPOCH + Duration::from_nanos(nanos));
            document.stamp = Some(Stamp { modified, length, hash });
        }
        document.csv = read_style(&get);
        // 元のファイルが控えを取ったときのままなら、変えていない行を書き戻すのと、
        // 保存のときの統合に使う。
        if let Some(path) = &document.path
            && document.stamp.is_some()
            && document.changed_outside().is_ok_and(|changed| !changed)
            && let Ok((bytes, _)) = read_file(path)
        {
            document.origin = Some(match &document.csv {
                Some(style) => {
                    let bytes = Arc::new(bytes);
                    document.source = Source::new(bytes.clone(), style, 0);
                    Origin::Text(bytes)
                }
                None => Origin::Zip(bytes.into()),
            });
        }
        for kind in get("kinds").unwrap_or_default().split_whitespace() {
            let mut parts = kind.split(':');
            let mut next = || parts.next()?.parse::<u32>().ok();
            if let (Some(sheet), Some(column), Some(kind)) = (next(), next(), next()) {
                let kind = match kind {
                    1 => ColumnKind::Text,
                    2 => ColumnKind::Number,
                    3 => ColumnKind::Date,
                    _ => ColumnKind::Auto,
                };
                document.book.restore_column_kind(sheet as usize, column, kind);
            }
        }
        Ok((document, self.slot))
    }

    pub fn discard(self) -> Result<()> {
        self.slot.discard()
    }
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// `名前=値` を1行ずつ並べる。
fn details(document: &Document) -> String {
    let mut lines = Vec::new();
    let mut add = |key: &str, value: String| {
        let value = value.replace('%', "%25").replace('\n', "%0A").replace('\r', "%0D");
        lines.push(format!("{key}={value}\n"));
    };
    if let Some(path) = &document.path {
        add("path", path.to_string_lossy().into_owned());
    }
    if let Some(stamp) = &document.stamp {
        add("length", stamp.length.to_string());
        add("hash", stamp.hash.to_string());
        let modified = stamp.modified.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        if let Some(modified) = modified {
            add("modified", modified.as_nanos().to_string());
        }
    }
    if let Some(style) = &document.csv {
        add("encoding", style.charset.encoding.name().to_owned());
        add("bom", style.charset.bom.to_string());
        add("newline", style.newline.text().to_owned());
        add("separator", style.separator.to_string());
        add("quote_all", style.quote_all.to_string());
        add("quote_empty", style.quote_empty.to_string());
        add("ends", style.ends_with_newline.to_string());
        if let Some(columns) = style.empty_columns {
            add("empty_columns", columns.to_string());
        }
        add("empty_rows", style.empty_rows.to_string());
    }
    let mut kinds = Vec::new();
    for sheet in 0..document.book.sheet_names().count() {
        for (column, kind) in document.book.column_kinds(sheet) {
            let kind = match kind {
                ColumnKind::Auto => 0,
                ColumnKind::Text => 1,
                ColumnKind::Number => 2,
                ColumnKind::Date => 3,
            };
            kinds.push(format!("{sheet}:{column}:{kind}"));
        }
    }
    add("kinds", kinds.join(" "));
    lines.concat()
}

fn read_details(text: &str) -> HashMap<String, String> {
    text.split('\n')
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| {
            let value = value.replace("%0D", "\r").replace("%0A", "\n").replace("%25", "%");
            (key.to_owned(), value)
        })
        .collect()
}

fn read_style<'a>(get: &impl Fn(&str) -> Option<&'a str>) -> Option<CsvStyle> {
    let on = |key: &str| get(key) == Some("true");
    Some(CsvStyle {
        charset: Charset::from_label(get("encoding")?, on("bom"))?,
        newline: match get("newline")? {
            "\n" => Newline::Lf,
            "\r" => Newline::Cr,
            _ => Newline::CrLf,
        },
        separator: get("separator")?.chars().next()?,
        quote_all: on("quote_all"),
        quote_empty: on("quote_empty"),
        ends_with_newline: on("ends"),
        empty_columns: get("empty_columns").and_then(|count| count.parse().ok()),
        empty_rows: get("empty_rows").and_then(|count| count.parse().ok()).unwrap_or(0),
    })
}
