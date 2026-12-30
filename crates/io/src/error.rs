//! 読み書きの失敗と、進み具合・中止の受け渡し。

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use rust_crisp_sheet_core::EditError;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// ファイルの中身が壊れている。何が読めなかったかを持つ。
    Damaged(String),
    /// 対応していない種類のファイル。
    Unsupported(&'static str),
    /// 大きすぎる。
    TooBig(&'static str),
    /// 保存先の文字コードで書けない文字がある。
    Unencodable {
        encoding: &'static str,
        count: usize,
        first: String,
    },
    /// 保存先の形式で書けない内容がある。
    Unwritable(String),
    /// 開いた後に、ほかで変更された。
    ChangedOutside,
    ReadOnly,
    /// 置き換えが、ウイルス対策などに止められた。
    Blocked,
    Cancelled,
    Edit(EditError),
}

impl Error {
    /// ほかのアプリが使っていて、今は書けない（ERROR_SHARING_VIOLATION、ERROR_LOCK_VIOLATION）。
    pub fn is_busy(&self) -> bool {
        matches!(self, Error::Io(error) if matches!(error.raw_os_error(), Some(32 | 33)))
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, Error::Io(error) if error.kind() == std::io::ErrorKind::NotFound)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // ほかのアプリが使っている（ERROR_SHARING_VIOLATION、ERROR_LOCK_VIOLATION）。
            Error::Io(error) if matches!(error.raw_os_error(), Some(32 | 33)) => f.write_str(
                "ほかのアプリがこのファイルを使っています。閉じてから、もう一度試してください",
            ),
            Error::Io(error) => match error.kind() {
                std::io::ErrorKind::NotFound => f.write_str("ファイルが見つかりません"),
                std::io::ErrorKind::PermissionDenied => {
                    f.write_str("このファイルを使う権限がありません")
                }
                std::io::ErrorKind::StorageFull => {
                    f.write_str("保存先の空きが足りません。元のファイルは変わっていません")
                }
                _ => write!(f, "ファイルを読み書きできませんでした（{error}）"),
            },
            Error::Damaged(what) => write!(f, "ファイルが壊れています（{what}）"),
            Error::Unsupported(what) => f.write_str(what),
            Error::TooBig(what) => write!(f, "大きすぎて開けません（{what}）"),
            Error::Unencodable { encoding, count, first } => write!(
                f,
                "{encoding} で書けない文字を含むセルが{count}個あります（最初は {first}）。\
                 UTF-8 で保存すると、すべて残せます"
            ),
            Error::Unwritable(what) => f.write_str(what),
            Error::ChangedOutside => {
                f.write_str("開いた後に、ほかのアプリがこのファイルを変更しました")
            }
            Error::ReadOnly => {
                f.write_str("読み取り専用のファイルです。別の名前で保存してください")
            }
            Error::Blocked => f.write_str(
                "ほかのアプリ（ウイルス対策など）に止められて、保存できませんでした。\
                 別のフォルダに保存してください",
            ),
            Error::Cancelled => f.write_str("中止しました"),
            Error::Edit(error) => error.fmt(f),
        }
    }
}

impl Error {
    /// 記録に残すための種類。セルの内容が入りうる説明は含めない。
    pub fn code(&self) -> String {
        match self {
            Error::Io(error) => match error.raw_os_error() {
                Some(code) => format!("Io({:?}, {code})", error.kind()),
                None => format!("Io({:?})", error.kind()),
            },
            Error::Damaged(_) => "Damaged".to_owned(),
            Error::Unsupported(_) => "Unsupported".to_owned(),
            Error::TooBig(_) => "TooBig".to_owned(),
            Error::Unencodable { encoding, count, .. } => {
                format!("Unencodable({encoding}, {count})")
            }
            Error::Unwritable(_) => "Unwritable".to_owned(),
            Error::ChangedOutside => "ChangedOutside".to_owned(),
            Error::ReadOnly => "ReadOnly".to_owned(),
            Error::Blocked => "Blocked".to_owned(),
            Error::Cancelled => "Cancelled".to_owned(),
            Error::Edit(_) => "Edit".to_owned(),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<EditError> for Error {
    fn from(error: EditError) -> Self {
        match error {
            EditError::OutOfRange => Error::TooBig("1,048,576 行、16,384 列まで"),
            other => Error::Edit(other),
        }
    }
}

impl From<quick_xml::Error> for Error {
    fn from(error: quick_xml::Error) -> Self {
        match error {
            quick_xml::Error::Io(error) => {
                Error::Io(std::io::Error::new(error.kind(), error.to_string()))
            }
            other => Error::Damaged(other.to_string()),
        }
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(error: zip::result::ZipError) -> Self {
        match error {
            zip::result::ZipError::Io(error) => Error::Io(error),
            other => Error::Damaged(other.to_string()),
        }
    }
}

/// 裏で動く読み書きの、進み具合と中止。画面と作業の両方から使う。
#[derive(Debug, Default)]
pub struct Watch {
    cancelled: AtomicBool,
    /// 1000分の1を単位とした進み具合。
    done: AtomicU32,
}

impl Watch {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// 0から1までの進み具合。
    pub fn progress(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / 1000.
    }

    /// 進み具合を記し、中止されていれば止める。
    pub(crate) fn step(&self, done: f32) -> Result<()> {
        self.done.store((done.clamp(0., 1.) * 1000.) as u32, Ordering::Relaxed);
        self.check()
    }

    /// 中止されていれば止める。
    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
    }
}
