//! 保存のたびに残す版（N7）。

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{Error, Result};
use crate::file::replace;
use crate::side::{Side, fnv1a64};

/// 版の情報の1行目に書く形式の版。
const META_VERSION: &str = "TEV1";
/// 取り出しと保存の大きさの上限（2 GB）。
const MAX_BYTES: u64 = 2 << 30;
/// 版の情報の大きさの上限。
const MAX_META_BYTES: u64 = 64 << 10;
/// すべて残す期間（日）。
const KEEP_ALL_DAYS: u64 = 30;
const DAY_SECS: u64 = 86_400;

/// 保存した1つの版。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub time: SystemTime,
    pub user: String,
    pub name: Option<String>,
    pub mark: u64,
    id: String,
    packed: bool,
    size: u64,
}

impl Version {
    /// 名前のほかが同じ、同じ版か。
    pub fn is_same(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

/// ファイルの中身から、実行ごとに変わらない印（FNV-1a 64 ビット）を作る。
pub fn mark_of(path: &Path) -> Result<u64> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(1 << 16, file);
    let mut buffer = vec![0u8; 1 << 16];
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        for &byte in &buffer[..count] {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    Ok(hash)
}

/// 今のファイルの写しを残す。
/// 直前の版と中身が同じなら写しを増やさず、それを返す（名前を渡したら付ける）。
pub fn keep(side: &Side, file: &Path, user: &str, name: Option<&str>) -> Result<Version> {
    keep_at(side, file, user, name, SystemTime::now())
}

fn keep_at(
    side: &Side,
    file: &Path,
    user: &str,
    name: Option<&str>,
    time: SystemTime,
) -> Result<Version> {
    let size = fs::metadata(file)?.len();
    if size > MAX_BYTES {
        return Err(Error::TooBig("ファイルは 2 GB まで"));
    }
    let mark = mark_of(file)?;
    let clean_name = clean_name(name);

    let existing = list(side)?;
    if let Some(latest) = existing.first()
        && latest.mark == mark
        && latest.size == size
        // 利用者が付けた名前は、ほかの名前で上書きしない。
        && (clean_name.is_none() || latest.name.is_none() || latest.name == clean_name)
    {
        return match clean_name.as_deref() {
            Some(new_name) => rename(side, latest, Some(new_name)),
            None => Ok(latest.clone()),
        };
    }

    let dir = side.folder().join("versions");
    fs::create_dir_all(&dir)?;
    let packed = should_pack(file);
    let (id, tmp_payload, tmp_file) = create_temp_payload(&dir, time, user, packed)?;

    let write_result = (|| -> Result<()> {
        let mut reader = BufReader::with_capacity(1 << 16, File::open(file)?);
        if packed {
            let mut zip = ZipWriter::new(BufWriter::with_capacity(1 << 16, &tmp_file));
            zip.start_file("data", zip_options())?;
            copy_limited(&mut reader, &mut zip, MAX_BYTES)?;
            zip.finish()?.flush()?;
        } else {
            let mut writer = BufWriter::with_capacity(1 << 16, &tmp_file);
            copy_limited(&mut reader, &mut writer, MAX_BYTES)?;
            writer.flush()?;
        }
        tmp_file.sync_all()?;
        Ok(())
    })();
    drop(tmp_file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp_payload);
        return Err(error);
    }

    let payload_path = dir.join(payload_name(&id, packed));
    if let Err(error) = fs::rename(&tmp_payload, &payload_path) {
        let _ = fs::remove_file(&tmp_payload);
        return Err(error.into());
    }

    let version = Version {
        time,
        user: user.to_owned(),
        name: clean_name,
        mark,
        id: id.clone(),
        packed,
        size,
    };
    let meta_path = dir.join(meta_name(&id));
    if let Err(error) = write_meta_new(&dir, &id, &meta_path, &version) {
        let _ = fs::remove_file(&payload_path);
        return Err(error);
    }
    Ok(version)
}

/// 残っている版の一覧（新しい順）。壊れた・知らないファイルは飛ばす。
pub fn list(side: &Side) -> Result<Vec<Version>> {
    let dir = side.folder().join("versions");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut versions = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if !path.is_file() {
            continue;
        }
        let Some(id) = path.file_name().and_then(|n| n.to_str()?.strip_suffix(".meta")) else {
            continue;
        };
        if !is_valid_id(id) {
            continue;
        }
        let Some(version) = read_meta(&path, id) else { continue };
        if !dir.join(payload_name(&version.id, version.packed)).is_file() {
            continue;
        }
        versions.push(version);
    }
    versions.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| b.id.cmp(&a.id)));
    Ok(versions)
}

/// 版に名前を付ける（`None` で名前を外す）。
pub fn rename(side: &Side, version: &Version, name: Option<&str>) -> Result<Version> {
    if !is_valid_id(&version.id) {
        return Err(Error::Damaged("版の番号が正しくありません".to_owned()));
    }
    let meta_path = side.folder().join("versions").join(meta_name(&version.id));
    if !meta_path.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "版が見つかりません").into());
    }
    let updated = Version { name: clean_name(name), ..version.clone() };
    let text = encode_meta(&updated);
    replace(&meta_path, |mut file| {
        file.write_all(text.as_bytes())?;
        Ok(())
    })?;
    Ok(updated)
}

/// 版の中身を `to` へ取り出す。大きさの上限は 2 GB。
pub fn copy_to(side: &Side, version: &Version, to: &Path) -> Result<()> {
    if !is_valid_id(&version.id) {
        return Err(Error::Damaged("版の番号が正しくありません".to_owned()));
    }
    let payload_path =
        side.folder().join("versions").join(payload_name(&version.id, version.packed));
    let source = File::open(&payload_path)?;
    if version.packed {
        let mut archive = ZipArchive::new(source)?;
        if archive.is_empty() {
            return Err(Error::Damaged("版の中身が空です".to_owned()));
        }
        let mut entry = archive.by_index(0)?;
        if entry.size() > MAX_BYTES {
            return Err(Error::TooBig("取り出すファイルは 2 GB まで"));
        }
        replace(to, |out| {
            let mut writer = BufWriter::with_capacity(1 << 16, out);
            copy_limited(&mut entry, &mut writer, MAX_BYTES)?;
            writer.flush()?;
            Ok(())
        })
    } else {
        if source.metadata()?.len() > MAX_BYTES {
            return Err(Error::TooBig("取り出すファイルは 2 GB まで"));
        }
        let mut reader = BufReader::with_capacity(1 << 16, source);
        replace(to, |out| {
            let mut writer = BufWriter::with_capacity(1 << 16, out);
            copy_limited(&mut reader, &mut writer, MAX_BYTES)?;
            writer.flush()?;
            Ok(())
        })
    }
}

/// 古い版を間引く。30日以内はすべて、それより前は端末の暦の1日に1つ（その日の最後）を残す。
/// 名前つきの版と、壊れた・知らないファイルは消さない。消した件数を返す。
pub fn prune(side: &Side, now: SystemTime) -> Result<usize> {
    prune_with_day(side, now, local_day)
}

fn prune_with_day(
    side: &Side,
    now: SystemTime,
    day_of: impl Fn(SystemTime) -> i64,
) -> Result<usize> {
    let versions = list(side)?;
    let dir = side.folder().join("versions");
    let keep_window = Duration::from_secs(KEEP_ALL_DAYS * DAY_SECS);
    let mut kept_days: HashSet<i64> = HashSet::new();
    let mut removed = 0usize;

    // `versions` は新しい順なので、各暦日で最初に残したものがその日の最後になる。
    for version in &versions {
        let old = now.duration_since(version.time).is_ok_and(|age| age > keep_window);
        let day = day_of(version.time);
        if !old || version.name.is_some() || kept_days.insert(day) {
            kept_days.insert(day);
            continue;
        }
        // 情報ファイルを先に消し、途中で止まっても壊れた版として見えないようにする。
        remove_if_present(&dir.join(meta_name(&version.id)))?;
        remove_if_present(&dir.join(payload_name(&version.id, version.packed)))?;
        removed += 1;
    }
    Ok(removed)
}

// ---- 補助 ----

fn clean_name(name: Option<&str>) -> Option<String> {
    name.filter(|s| !s.is_empty()).map(str::to_owned)
}

fn should_pack(file: &Path) -> bool {
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or_default();
    matches!(ext.to_ascii_lowercase().as_str(), "csv" | "tsv" | "txt" | "tab")
}

fn zip_options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(4))
        .large_file(true)
}

fn payload_name(id: &str, packed: bool) -> String {
    if packed { format!("{id}.zip") } else { format!("{id}.raw") }
}

fn meta_name(id: &str) -> String {
    format!("{id}.meta")
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn create_temp_payload(
    dir: &Path,
    time: SystemTime,
    user: &str,
    packed: bool,
) -> Result<(String, PathBuf, File)> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let millis = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let user_hash = (fnv1a64(user.as_bytes()) & 0xffff_ffff) as u32;
    let pid = std::process::id();
    for _ in 0..1000 {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{millis:016}-{user_hash:08x}-{pid:08x}-{seq:08x}");
        let payload = dir.join(payload_name(&id, packed));
        let meta = dir.join(meta_name(&id));
        if payload.exists() || meta.exists() {
            continue;
        }
        let tmp = dir.join(format!("~{id}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((id, tmp, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(Error::Unwritable("版の場所を作れませんでした".to_owned()))
}

fn write_meta_new(dir: &Path, id: &str, final_path: &Path, version: &Version) -> Result<()> {
    let tmp = dir.join(format!("~{id}.meta.tmp"));
    let text = encode_meta(version);
    let wrote = (|| -> Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = wrote {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp, final_path) {
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }
    Ok(())
}

fn copy_limited<R: Read, W: Write>(reader: &mut R, writer: &mut W, limit: u64) -> Result<u64> {
    let mut buffer = vec![0u8; 1 << 16];
    let mut total = 0u64;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total = total.saturating_add(count as u64);
        if total > limit {
            return Err(Error::TooBig("取り出すファイルは 2 GB まで"));
        }
        writer.write_all(&buffer[..count])?;
    }
    Ok(total)
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

// ---- 版の情報の読み書き ----

fn encode_meta(version: &Version) -> String {
    let (sign, secs, nanos) = match version.time.duration_since(UNIX_EPOCH) {
        Ok(d) => ('+', d.as_secs(), d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            ('-', d.as_secs(), d.subsec_nanos())
        }
    };
    let mut body =
        format!("{META_VERSION}\ntime={sign}{secs}.{nanos:09}\nuser={}\n", escape(&version.user),);
    if let Some(name) = &version.name {
        body.push_str(&format!("name={}\n", escape(name)));
    }
    body.push_str(&format!(
        "mark={:016x}\npacked={}\nsize={}\n",
        version.mark,
        u8::from(version.packed),
        version.size
    ));
    let check = fnv1a64(body.as_bytes());
    body.push_str(&format!("check={check:016x}\n"));
    body
}

fn read_meta(path: &Path, id: &str) -> Option<Version> {
    let file = File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_META_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_META_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_META_BYTES {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let (body, check_line) = text.trim_end_matches('\n').rsplit_once("\ncheck=")?;
    if check_line.len() != 16 {
        return None;
    }
    let wanted = u64::from_str_radix(check_line, 16).ok()?;
    let mut checked = body.to_owned();
    checked.push('\n');
    if fnv1a64(checked.as_bytes()) != wanted {
        return None;
    }

    let mut lines = body.split('\n');
    if lines.next()? != META_VERSION {
        return None;
    }
    let mut time = None;
    let mut user = None;
    let mut name = None;
    let mut mark = None;
    let mut packed = None;
    let mut size = None;
    for line in lines {
        let (key, value) = line.split_once('=')?;
        match key {
            "time" => time = Some(parse_time(value)?),
            "user" => user = Some(unescape(value)?),
            "name" => name = Some(unescape(value)?),
            "mark" if value.len() == 16 => mark = Some(u64::from_str_radix(value, 16).ok()?),
            "packed" => {
                packed = Some(match value {
                    "0" => false,
                    "1" => true,
                    _ => return None,
                });
            }
            "size" => size = Some(value.parse::<u64>().ok()?),
            _ => return None,
        }
    }
    Some(Version {
        time: time?,
        user: user?,
        name: name.filter(|s| !s.is_empty()),
        mark: mark?,
        id: id.to_owned(),
        packed: packed?,
        size: size?,
    })
}

fn parse_time(text: &str) -> Option<SystemTime> {
    let (negative, rest) = if let Some(rest) = text.strip_prefix('+') {
        (false, rest)
    } else {
        (true, text.strip_prefix('-')?)
    };
    let (secs_str, nanos_str) = rest.split_once('.')?;
    let secs: u64 = secs_str.parse().ok()?;
    let nanos: u32 = nanos_str.parse().ok()?;
    if nanos >= 1_000_000_000 {
        return None;
    }
    let duration = Duration::new(secs, nanos);
    if negative { UNIX_EPOCH.checked_sub(duration) } else { UNIX_EPOCH.checked_add(duration) }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                '\\' => out.push('\\'),
                't' => out.push('\t'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                _ => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

// ---- 端末の暦 ----

/// その端末の暦での通算日。同じ暦の日は同じ値になる。
fn local_day(time: SystemTime) -> i64 {
    local_secs(time).div_euclid(DAY_SECS as i64)
}

/// その端末の時計での、1970-01-01 0:00 からの秒数。
pub fn local_secs(time: SystemTime) -> i64 {
    let utc = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs().min(i64::MAX as u64) as i64,
        Err(e) => {
            let d = e.duration();
            -(d.as_secs().min(i64::MAX as u64) as i64) - i64::from(d.subsec_nanos() > 0)
        }
    };
    to_local(utc).unwrap_or(utc)
}

#[cfg(windows)]
fn to_local(utc: i64) -> Option<i64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;

    const UNIX_TO_WIN_SECS: i64 = 11_644_473_600;
    const TICKS_PER_SEC: i64 = 10_000_000;

    let ticks = utc.checked_add(UNIX_TO_WIN_SECS)?.checked_mul(TICKS_PER_SEC)?;
    let ticks = u64::try_from(ticks).ok()?;
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut local = FILETIME::default();
    // SAFETY: 異なる2つの有効な FILETIME を渡すだけ。
    unsafe { FileTimeToLocalFileTime(&time, &mut local) }.ok()?;
    let ticks = (u64::from(local.dwHighDateTime) << 32) | u64::from(local.dwLowDateTime);
    Some(i64::try_from(ticks).ok()? / TICKS_PER_SEC - UNIX_TO_WIN_SECS)
}

#[cfg(not(windows))]
fn to_local(_utc: i64) -> Option<i64> {
    None
}

#[cfg(test)]
fn utc_day(time: SystemTime, offset_minutes: i32) -> i64 {
    let secs = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs().min(i64::MAX as u64) as i64,
        Err(e) => {
            let d = e.duration();
            -(d.as_secs().min(i64::MAX as u64) as i64) - i64::from(d.subsec_nanos() > 0)
        }
    };
    secs.saturating_add(i64::from(offset_minutes) * 60).div_euclid(DAY_SECS as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("te-ver-{tag}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn t(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn keep_dedup_rename_and_extract_csv_and_xlsx() {
        let dir = TempDir::new("basic");
        // CSV は zip に圧縮して残し、そのまま取り出せる。
        let csv = dir.put("data.csv", "品名,金額\r\nりんご,120\r\n".as_bytes());
        let side = Side::create(&csv).unwrap();
        let m1 = mark_of(&csv).unwrap();
        assert_eq!(m1, mark_of(&csv).unwrap());

        let v1 = keep(&side, &csv, "山田", None).unwrap();
        assert!(v1.packed);
        assert_eq!(v1.mark, m1);
        assert_eq!(v1.name, None);

        // 同じ中身をもう一度残しても写しが増えない。
        let v1_dup = keep(&side, &csv, "山田", None).unwrap();
        assert_eq!(v1_dup.id, v1.id);
        assert_eq!(list(&side).unwrap().len(), 1);

        // 同じ中身に名前を渡したら、直前の版に名前が付く。
        let v1_named = keep(&side, &csv, "山田", Some("初版")).unwrap();
        assert_eq!(v1_named.id, v1.id);
        assert_eq!(v1_named.name.as_deref(), Some("初版"));
        assert_eq!(list(&side).unwrap().len(), 1);

        // 中身を変えて保存すると新しい版が増える。
        fs::write(&csv, "品名,金額\r\nりんご,150\r\n").unwrap();
        let v2 = keep(&side, &csv, "佐藤", None).unwrap();
        assert_ne!(v2.id, v1.id);
        assert_eq!(list(&side).unwrap().len(), 2);

        // 名前の変更と削除。
        let v2_named = rename(&side, &v2, Some("提出版")).unwrap();
        assert_eq!(v2_named.name.as_deref(), Some("提出版"));
        let v2_plain = rename(&side, &v2_named, None).unwrap();
        assert_eq!(v2_plain.name, None);

        // 取り出して元の中身と一致する。
        let out = dir.0.join("restored.csv");
        copy_to(&side, &v1, &out).unwrap();
        assert_eq!(fs::read(&out).unwrap(), "品名,金額\r\nりんご,120\r\n".as_bytes());

        // xlsx は圧縮せずそのまま写す。
        let xlsx = dir.put("book.xlsx", b"PK\x03\x04dummy-xlsx-bytes");
        let xside = Side::create(&xlsx).unwrap();
        let xv = keep(&xside, &xlsx, "山田", None).unwrap();
        assert!(!xv.packed);
        let xout = dir.0.join("restored.xlsx");
        copy_to(&xside, &xv, &xout).unwrap();
        assert_eq!(fs::read(&xout).unwrap(), b"PK\x03\x04dummy-xlsx-bytes");
    }

    #[test]
    fn prune_keeps_30_days_one_per_day_before_and_all_named() {
        let dir = TempDir::new("prune");
        let csv = dir.put("a.csv", b"v0");
        let side = Side::create(&csv).unwrap();

        // 基準時刻：2026-12-29 12:00:00 UTC（仮の端末時差 UTC+9 なら 21:00 JST）
        let day0 = 1_798_545_600u64; // 2026-12-29 12:00 UTC
        let now = t(day0);

        let make = |content: &[u8], time: SystemTime, name: Option<&str>| {
            fs::write(&csv, content).unwrap();
            keep_at(&side, &csv, "u", name, time).unwrap()
        };

        // 30日以内（ちょうど30日前と1日前）→ どちらも残る
        let v_recent1 = make(b"r1", t(day0 - DAY_SECS), None);
        let v_boundary = make(b"r2", t(day0 - 30 * DAY_SECS), None);

        // 35日前の同じ暦日に3件（朝・昼の名前つき・夜）→ 昼の名前つきと夜が残る
        let old_day = day0 - 35 * DAY_SECS; // 12:00 UTC
        let _v_old_morning = make(b"o1", t(old_day - 4 * 3600), None);
        let v_old_named = make(b"o2", t(old_day - 2 * 3600), Some("提出版"));
        let v_old_evening = make(b"o3", t(old_day), None);

        // 40日前に2件（両方名前なし）→ 遅いほうだけ残る
        let older_day = day0 - 40 * DAY_SECS;
        let _v_older_early = make(b"p1", t(older_day - 3600), None);
        let v_older_late = make(b"p2", t(older_day), None);

        // 壊れた・知らないファイルは消されない。
        let vdir = side.folder().join("versions");
        let foreign = vdir.join("notes.txt");
        let corrupt = vdir.join("bad-id.meta");
        fs::write(&foreign, b"keep me").unwrap();
        fs::write(&corrupt, b"corrupt meta").unwrap();

        let removed = prune_with_day(&side, now, |time| utc_day(time, 0)).unwrap();
        assert_eq!(removed, 2);

        let left = list(&side).unwrap();
        let ids: Vec<&str> = left.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                v_recent1.id.as_str(),
                v_boundary.id.as_str(),
                v_old_evening.id.as_str(),
                v_old_named.id.as_str(),
                v_older_late.id.as_str(),
            ]
        );
        assert!(foreign.is_file());
        assert!(corrupt.is_file());

        // 公開の prune(side, now) も端末の暦で問題なく動く。
        assert_eq!(prune(&side, now).unwrap(), 0);
    }

    #[test]
    fn prune_respects_local_calendar_boundary() {
        let dir = TempDir::new("tz");
        let csv = dir.put("a.csv", b"init");
        let side = Side::create(&csv).unwrap();

        // UTC の同じ日（14:00 と 16:00）は、UTC+9（JST）では 23:00 と翌日 01:00 で別の日になる。
        let base = 1_700_006_400u64; // 2023-11-15 00:00 UTC
        let t_14 = t(base + 14 * 3600);
        let t_16 = t(base + 16 * 3600);
        let now = t(base + 60 * DAY_SECS);

        fs::write(&csv, b"first").unwrap();
        keep_at(&side, &csv, "u", None, t_14).unwrap();
        fs::write(&csv, b"second").unwrap();
        keep_at(&side, &csv, "u", None, t_16).unwrap();

        // UTC+9 では別の暦日なのでどちらも残る。
        assert_eq!(prune_with_day(&side, now, |time| utc_day(time, 9 * 60)).unwrap(), 0);
        assert_eq!(list(&side).unwrap().len(), 2);

        // UTC では同じ暦日なので1つ消える。
        assert_eq!(prune_with_day(&side, now, |time| utc_day(time, 0)).unwrap(), 1);
        assert_eq!(list(&side).unwrap().len(), 1);
    }

    #[test]
    fn concurrent_keeps_do_not_collide() {
        let dir = TempDir::new("threads");
        let f1 = dir.put("a.csv", b"content-1");
        let f2 = dir.put("b.csv", b"content-2");
        let side = Side::create(&f1).unwrap();

        let s1 = side.clone();
        let s2 = side.clone();
        let h1 = std::thread::spawn(move || keep(&s1, &f1, "Alice", None).unwrap());
        let h2 = std::thread::spawn(move || keep(&s2, &f2, "Bob", None).unwrap());
        let v1 = h1.join().unwrap();
        let v2 = h2.join().unwrap();
        assert_ne!(v1.id, v2.id);
        assert_eq!(list(&side).unwrap().len(), 2);
    }
}
