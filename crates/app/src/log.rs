//! エラーの記録。利用者のアプリデータのフォルダに置く。
//!
//! セルの内容とファイルの名前は書かない。異常終了の説明文にはセルの文字が入ることがあるので、
//! 起きた場所だけを書く。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rust_crisp_sheet_io::Error;

use crate::settings::Settings;

/// これを超えたら、1つ前の記録として残し、新しく始める。
const MOST: u64 = 256 * 1024;

fn place() -> Option<PathBuf> {
    Settings::file_path().map(|path| path.with_file_name("errors.log"))
}

/// 読み書きの失敗を残す。中止は失敗ではない。
pub fn failed(what: &str, error: &Error) {
    if !matches!(error, Error::Cancelled) {
        write(&format!("{what} {}", error.code()));
    }
}

/// 異常終了したときに、場所を残す。
pub fn watch_panics() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let at = info.location().map(ToString::to_string).unwrap_or_default();
        write(&format!("異常終了 {at}"));
        usual(info);
    }));
}

fn write(line: &str) {
    if let Some(path) = place() {
        // 記録できなくても、作業は続ける。
        let _ = append(&path, line, MOST);
    }
}

fn append(path: &Path, line: &str, most: u64) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    if std::fs::metadata(path).is_ok_and(|data| data.len() > most) {
        std::fs::rename(path, path.with_extension("old.log"))?;
    }
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |passed| passed.as_secs());
    let mut file = std::fs::File::options().create(true).append(true).open(path)?;
    // 1行を1度に書き、ほかの窓の記録と混ざらないようにする。
    file.write_all(format!("{} {} {line}\n", stamp(seconds), env!("CARGO_PKG_VERSION")).as_bytes())
}

/// 協定世界時の日時。
fn stamp(seconds: u64) -> String {
    // 0000-03-01 から数える。うるう日が年の終わりに来るので、計算が単純になる。
    let days = seconds / 86_400 + 719_468;
    let era = days / 146_097;
    let day = days % 146_097;
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let rest = day - (365 * year + year / 4 - year / 100);
    let month = (5 * rest + 2) / 153;
    let date = rest - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    format!(
        "{:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}Z",
        year + era * 400 + next
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_dates() {
        assert_eq!(stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(stamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(stamp(1_798_463_450), "2026-12-28T13:10:50Z");
    }

    #[test]
    fn old_lines_move_aside() {
        let folder =
            std::env::temp_dir().join(format!("rust_crisp_sheet_log_{}", std::process::id()));
        let path = folder.join("errors.log");
        append(&path, "1つ目", 10).unwrap();
        append(&path, "2つ目", 10).unwrap();
        let now = std::fs::read_to_string(&path).unwrap();
        let old = std::fs::read_to_string(folder.join("errors.old.log")).unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(now.contains("2つ目") && !now.contains("1つ目"));
        assert!(old.contains("1つ目"));
    }

    #[test]
    fn cell_text_is_not_recorded() {
        let secret = || "給与 300000".to_owned();
        for error in [
            Error::Damaged(secret()),
            Error::Unwritable(secret()),
            Error::Unencodable { encoding: "Shift_JIS", count: 1, first: secret() },
            Error::Edit(rust_crisp_sheet_core::EditError::Engine(secret())),
            Error::Io(std::io::Error::other(secret())),
        ] {
            let code = error.code();
            assert!(!code.is_empty() && !code.contains("給与"), "{code}");
        }
    }
}
