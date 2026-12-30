//! 今、同じファイルを開いている人（N7）。通信はせず、共有フォルダのファイルだけで伝える。
//!
//! 認められた隠しフォルダ `.RustCrispSheet` に、開いている間だけ小さなファイルを置く。
//! Excel が開いている人は、Excel が置く `~$` のファイルから読む。

use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::error::{Error, Result};
use crate::side::Side;

/// 印を新しくする間隔。
pub const INTERVAL: Duration = Duration::from_secs(10);
/// これより長く新しくなっていない印は、残骸とみなす。スリープ中の人も、起きれば戻る。
const STALE: Duration = Duration::from_secs(90);
const EXTENSION: &str = "open";
const MAX_NAME: u64 = 1_024;

/// 開いている人。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Person {
    pub name: String,
    /// Excel で開いている。
    pub excel: bool,
}

/// 自分が開いている印。落とすと消える。異常終了しても、Windows が消す。
#[derive(Debug)]
pub struct Presence {
    place: PathBuf,
    file: Option<File>,
    user: String,
}

impl Presence {
    /// 印を置く。`writer` は、人とパソコンを分ける名前。
    pub fn join(side: &Side, user: &str, writer: &str) -> Result<Self> {
        let folder = side.folder().join("open");
        fs::create_dir_all(&folder)?;
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in writer.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        for number in 0..100 {
            let name = format!("{hash:016x}-{}-{number}.{EXTENSION}", std::process::id());
            let place = folder.join(name);
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt as _;
                // ほかの人は読めて、書けない。閉じたら消す（FILE_FLAG_DELETE_ON_CLOSE）。
                options.access_mode(0x4000_0000 | 0x0001_0000);
                options.share_mode(1 | 4).custom_flags(0x0400_0000);
            }
            match options.open(&place) {
                Ok(file) => {
                    let mut found = Self { place, file: Some(file), user: user.to_owned() };
                    found.refresh()?;
                    return Ok(found);
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::Unwritable("開いている印を置けませんでした".to_owned()))
    }

    /// まだ開いていることを伝える。
    pub fn refresh(&mut self) -> Result<()> {
        let Some(file) = &mut self.file else { return Ok(()) };
        file.rewind()?;
        file.write_all(self.user.replace(char::is_control, "").as_bytes())?;
        file.sync_all()?;
        Ok(())
    }

    pub fn is_for(&self, side: &Side, user: &str) -> bool {
        self.user == user && self.place.parent().and_then(Path::parent) == Some(side.folder())
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.file = None;
        // Windows では、もう消えている。
        let _ = fs::remove_file(&self.place);
    }
}

/// 自分のほかに、`path` を開いている人。`own` は自分の印。
pub fn others(path: &Path, side: Option<&Side>, own: Option<&Presence>) -> Vec<Person> {
    let mut found = Vec::new();
    if let Some(folder) = side.map(|side| side.folder().join("open"))
        && let Ok(entries) = fs::read_dir(&folder)
    {
        // 時計はパソコンごとに違うので、同じ場所に書いた自分の印の時刻と比べる。
        let now = own
            .and_then(|own| fs::metadata(&own.place).ok()?.modified().ok())
            .unwrap_or_else(SystemTime::now);
        for place in entries.flatten().map(|entry| entry.path()) {
            let mine = own.is_some_and(|own| own.place.file_name() == place.file_name());
            if mine || place.extension().is_none_or(|e| e != EXTENSION) {
                continue;
            }
            let written = fs::metadata(&place).and_then(|data| data.modified());
            if written.is_ok_and(|at| now.duration_since(at).is_ok_and(|age| age > STALE)) {
                continue;
            }
            if let Some(name) = read_text(&place) {
                found.push(Person { name, excel: false });
            }
        }
    }
    found.extend(excel_user(path).map(|name| Person { name, excel: true }));
    found.sort();
    found
}

fn read_some(place: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(place).ok()?.take(MAX_NAME).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn clean(name: &str) -> String {
    let name: String = name.replace(char::is_control, "").trim().chars().take(40).collect();
    if name.is_empty() { "名前のない人".to_owned() } else { name }
}

fn read_text(place: &Path) -> Option<String> {
    Some(clean(&String::from_utf8_lossy(&read_some(place)?)))
}

/// Excel が開いている間に置く `~$名前.xlsx` の中の、使っている人の名前。
fn excel_user(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let bytes = read_some(&path.with_file_name(format!("~${name}")))?;
    Some(clean(&excel_name(&bytes)))
}

/// 先頭は、1バイトの長さと、その文字コードでの名前。55バイト目から、2バイトの長さと UTF-16 の名前。
fn excel_name(bytes: &[u8]) -> String {
    let wide = || {
        let length = usize::from(u16::from_le_bytes([*bytes.get(55)?, *bytes.get(56)?]));
        let units = bytes.get(57..57 + length * 2)?.as_chunks::<2>().0;
        let units: Vec<u16> = units.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        (length > 0).then(|| String::from_utf16_lossy(&units))
    };
    wide().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("te-presence-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn people_appear_while_open_and_leave_nothing_behind() {
        let folder = Folder::new("join");
        let path = folder.0.join("表.xlsx");
        let side = Side::create(&path).unwrap();
        let mine = Presence::join(&side, "山田", "山田@A").unwrap();
        assert!(others(&path, Some(&side), Some(&mine)).is_empty());
        let mut other = Presence::join(&side, "鈴木\n", "鈴木@B").unwrap();
        other.refresh().unwrap();
        // 同じ人が、もう1つの窓で開いてもよい。
        let again = Presence::join(&side, "山田", "山田@A").unwrap();
        let names = |own| -> Vec<String> {
            others(&path, Some(&side), Some(own)).into_iter().map(|p| p.name).collect()
        };
        assert_eq!(names(&mine), ["山田", "鈴木"]);
        drop((other, again));
        assert!(names(&mine).is_empty());
        assert!(mine.is_for(&side, "山田") && !mine.is_for(&side, "佐藤"));
        drop(mine);
        assert_eq!(fs::read_dir(side.folder().join("open")).unwrap().count(), 0);
    }

    #[test]
    fn old_marks_are_ignored() {
        let folder = Folder::new("old");
        let path = folder.0.join("表.csv");
        let side = Side::create(&path).unwrap();
        let mine = Presence::join(&side, "山田", "山田@A").unwrap();
        let place = side.folder().join("open").join("dead.open");
        fs::write(&place, "鈴木").unwrap();
        assert_eq!(others(&path, Some(&side), Some(&mine)).len(), 1);
        let file = File::options().write(true).open(&place).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(600)).unwrap();
        drop(file);
        assert!(others(&path, Some(&side), Some(&mine)).is_empty());
    }

    #[test]
    fn excel_owner_files_are_read_even_when_damaged() {
        let folder = Folder::new("excel");
        let path = folder.0.join("表.xlsx");
        assert!(others(&path, None, None).is_empty());
        let mut bytes = vec![0x20; 165];
        bytes[0] = 4;
        bytes[55..57].copy_from_slice(&2u16.to_le_bytes());
        for (i, unit) in "佐藤".encode_utf16().enumerate() {
            bytes[57 + i * 2..59 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let owner = folder.0.join("~$表.xlsx");
        fs::write(&owner, &bytes).unwrap();
        let person = |name: &str| vec![Person { name: name.to_owned(), excel: true }];
        assert_eq!(others(&path, None, None), person("佐藤"));
        for damaged in [&b""[..], b"\x04abcd", &[0xFF; 60]] {
            fs::write(&owner, damaged).unwrap();
            assert_eq!(others(&path, None, None), person("名前のない人"));
        }
    }
}
