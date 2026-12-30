//! 履歴と版を置く隠しフォルダ `.RustCrispSheet`（N5・N7）。

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

/// 隠しフォルダの名前。
pub const NAME: &str = ".RustCrispSheet";

/// 表ごとのフォルダ名の長さの上限（バイト）。
const MAX_NAME_BYTES: usize = 120;

/// 表のファイル1つの、履歴と版を置く場所。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    folder: PathBuf,
}

impl Side {
    /// 隠しフォルダがすでにあるときだけ返す。何も作らない。
    pub fn find(file: &Path) -> Option<Self> {
        let (root, folder) = resolve(file)?;
        root.is_dir().then_some(Self { folder })
    }

    /// なければ、隠しフォルダを作る。利用者が認めた後にだけ呼ぶ。
    pub fn create(file: &Path) -> Result<Self> {
        let (root, folder) =
            resolve(file).ok_or(Error::Unsupported("ファイルの名前が正しくありません"))?;
        fs::create_dir_all(&root)?;
        hide(&root);
        fs::create_dir_all(&folder)?;
        Ok(Self { folder })
    }

    /// この表のための、`.RustCrispSheet` の中のフォルダ。
    pub fn folder(&self) -> &Path {
        &self.folder
    }
}

/// `.RustCrispSheet` と、その中の表ごとのフォルダの場所。
fn resolve(file: &Path) -> Option<(PathBuf, PathBuf)> {
    let raw = file.file_name()?.to_string_lossy();
    let name = safe_folder_name(&raw)?;
    let root = match file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(NAME),
        _ => PathBuf::from(NAME),
    };
    let folder = root.join(name);
    Some((root, folder))
}

/// 表のファイル名から、`.RustCrispSheet` の中だけで安全に使えるフォルダ名を作る。
/// 大文字と小文字だけが違う名前は、同じフォルダになる。
fn safe_folder_name(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_lowercase();
    let mut name: String = lower
        .chars()
        .map(|c| {
            let bad = matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
            if bad || c.is_control() { '_' } else { c }
        })
        .collect();
    if name.ends_with(['.', ' ']) {
        name.push('_');
    }
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    if is_reserved_device(stem) {
        name.insert(0, '_');
    }
    if name.len() > MAX_NAME_BYTES {
        let hash = fnv1a64(lower.as_bytes());
        let mut end = 100.min(name.len());
        while end > 0 && !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
        if name.ends_with(['.', ' ']) {
            name.push('_');
        }
        name.push_str(&format!("-{hash:016x}"));
    }
    let mut components = Path::new(&name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Some(name),
        _ => None,
    }
}

/// Windows の予約された装置名（大文字小文字を区別しない）か。
fn is_reserved_device(stem: &str) -> bool {
    matches!(
        stem,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

/// 実行ごとに変わらない FNV-1a（64 ビット）。
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(windows)]
fn hide(path: &Path) {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_HIDDEN, FILE_FLAGS_AND_ATTRIBUTES, GetFileAttributesW, SetFileAttributesW,
    };
    use windows::core::PCWSTR;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let name = PCWSTR(wide.as_ptr());
    // SAFETY: 0 で終わる文字列で、呼び出しの間は生きている。
    unsafe {
        let current = GetFileAttributesW(name);
        let flags = if current == u32::MAX {
            FILE_ATTRIBUTE_HIDDEN
        } else {
            FILE_FLAGS_AND_ATTRIBUTES(current | FILE_ATTRIBUTE_HIDDEN.0)
        };
        let _ = SetFileAttributesW(name, flags);
    }
}

#[cfg(not(windows))]
fn hide(_path: &Path) {}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let name = format!("te-side-{tag}-{}-{n}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn refused_folder_creates_nothing() {
        let dir = TempDir::new("refused");
        let file = dir.0.join("売上.xlsx");
        fs::write(&file, b"dummy").unwrap();
        assert_eq!(Side::find(&file), None);
        assert!(!dir.0.join(NAME).exists());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn create_and_find_use_same_folder_regardless_of_case() {
        let dir = TempDir::new("case");
        let upper = dir.0.join("Sales.XLSX");
        let lower = dir.0.join("sales.xlsx");

        let created = Side::create(&upper).unwrap();
        assert!(created.folder().is_dir());
        assert_eq!(created.folder().parent(), Some(dir.0.join(NAME).as_path()));

        // すでにあっても成功する。
        let again = Side::create(&lower).unwrap();
        assert_eq!(created, again);
        assert_eq!(Side::find(&lower), Some(created));

        // 別のファイルも .RustCrispSheet があれば find できるが、フォルダはまだ作らない。
        let other = dir.0.join("other.csv");
        let found = Side::find(&other).unwrap();
        assert!(!found.folder().exists());

        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt as _;
            use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, GetFileAttributesW};
            use windows::core::PCWSTR;
            let root = dir.0.join(NAME);
            let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: 0 で終わる文字列。
            let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
            assert_ne!(attrs, u32::MAX);
            assert_ne!(attrs & FILE_ATTRIBUTE_HIDDEN.0, 0);
        }
    }

    #[test]
    fn reserved_and_traversal_names_stay_inside_root() {
        let dir = TempDir::new("safe");
        let root = dir.0.join(NAME);
        for bad in ["CON.xlsx", "nul", "LPT1.csv", "aux.tsv", "foo.", "bar ", "..."] {
            let side = Side::create(&dir.0.join(bad)).unwrap();
            assert_eq!(side.folder().parent(), Some(root.as_path()), "{bad}");
            assert!(side.folder().is_dir(), "{bad}");
        }
        assert!(Side::create(&dir.0.join("..")).is_err());
        assert_eq!(Side::find(Path::new("")), None);
    }
}
