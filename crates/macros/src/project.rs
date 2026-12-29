//! `vbaProject.bin` の読み取り（MS-OVBA）。入れ物を開き、圧縮を戻して、元のコードを取り出す。

use std::fmt;
use std::io::{Cursor, Read};

use encoding_rs::Encoding;

use crate::steps::{self, Procedure};

/// 取り出すコード全体の大きさの上限。圧縮されたまま膨らむファイルで、メモリを使い切らないため。
const MAX_BYTES: usize = 16 << 20;
/// 入れ物の中の、1つの部品の大きさの上限。
const MAX_STREAM: u64 = 64 << 20;
const MAX_MODULES: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// パスワードなどで保護されている。中身は出さない。
    Protected,
    /// 読めない。わけを持つ。
    Damaged(&'static str),
    TooBig,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Protected => f.write_str("このマクロは保護されています。中身は表示しません"),
            Self::Damaged(why) => write!(f, "マクロを読めませんでした（{why}）"),
            Self::TooBig => f.write_str("マクロが大きすぎるため、表示できません"),
        }
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleKind {
    Standard,
    Class,
    /// ブックやシートに付いたもの。
    Document,
    Form,
}

#[derive(Clone, Debug)]
pub struct Module {
    pub name: String,
    pub kind: ModuleKind,
    /// Excel の画面に出るのと同じ行。
    pub lines: Vec<String>,
    pub procedures: Vec<Procedure>,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub modules: Vec<Module>,
}

/// `vbaProject.bin` を読む。
pub fn read(bytes: &[u8]) -> Result<Project> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes))
        .map_err(|_| Error::Damaged("入れ物が壊れています"))?;
    let mut stream = |path: &str, missing| -> Result<Vec<u8>> {
        let stream = file.open_stream(path).map_err(|_| Error::Damaged(missing))?;
        let mut out = Vec::new();
        let read = stream.take(MAX_STREAM + 1).read_to_end(&mut out);
        read.map_err(|_| Error::Damaged("途中で切れています"))?;
        if out.len() as u64 > MAX_STREAM { Err(Error::TooBig) } else { Ok(out) }
    };
    let settings = stream("/PROJECT", "設定がありません")?;
    if is_protected(&settings) {
        return Err(Error::Protected);
    }
    let mut left = MAX_BYTES;
    let dir = decompress(&stream("/VBA/dir", "目次がありません")?, &mut left)?;
    let (charset, found) = read_dir(&dir)?;
    let settings = charset.decode_without_bom_handling(&settings).0;
    let mut modules = Vec::with_capacity(found.len());
    for entry in found {
        let bytes = stream(&format!("/VBA/{}", entry.stream), "コードがありません")?;
        let packed = bytes.get(entry.offset..).ok_or(Error::Damaged("コードの場所が違います"))?;
        let code = decompress(packed, &mut left)?;
        let text = charset.decode_without_bom_handling(&code).0;
        let lines = visible_lines(&text);
        let kind = kind_of(&settings, &entry);
        modules.push(Module { name: entry.name, kind, lines, procedures: Vec::new() });
    }
    steps::fill(&mut modules);
    Ok(Project { modules })
}

impl Project {
    /// 読み込んだコードから作る。1つのモジュールだけを持つ。
    pub fn from_code(name: &str, code: &str) -> Self {
        let (name, lines) = (name.to_owned(), visible_lines(code));
        let module = Module { name, kind: ModuleKind::Standard, lines, procedures: Vec::new() };
        let mut modules = vec![module];
        steps::fill(&mut modules);
        Self { modules }
    }
}

/// Excel が画面に出さない `Attribute` の行を除く。
fn visible_lines(text: &str) -> Vec<String> {
    let hidden = |line: &&str| !line.starts_with("Attribute VB_") && !is_attribute_of(line);
    let mut lines: Vec<String> = text.lines().filter(hidden).map(str::to_owned).collect();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines
}

/// `Attribute 手続き.VB_Description = …` の形。
fn is_attribute_of(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("Attribute ") else { return false };
    rest.split_once(" = ").is_some_and(|(name, _)| name.contains(".VB_"))
}

fn kind_of(settings: &str, entry: &Entry) -> ModuleKind {
    if entry.standard {
        return ModuleKind::Standard;
    }
    for line in settings.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let name = value.split('/').next().unwrap_or(value).trim();
        if name.to_lowercase() != entry.name.to_lowercase() {
            continue;
        }
        match key {
            "Document" => return ModuleKind::Document,
            "BaseClass" => return ModuleKind::Form,
            _ => {}
        }
    }
    ModuleKind::Class
}

// ---- 保護 ----

/// 保護されているか。確かめられないものも、保護されているとみなす。
fn is_protected(settings: &[u8]) -> bool {
    let find = |key: &str| {
        settings.split(|b| *b == b'\n' || *b == b'\r').find_map(|line| {
            let value = line.strip_prefix(key.as_bytes())?.strip_prefix(b"=")?;
            unlock(value.trim_ascii().strip_prefix(b"\"")?.strip_suffix(b"\"")?)
        })
    };
    // 保護の設定は4バイトの 0、パスワードは1バイトの 0 なら、保護なし。
    let (Some(state), Some(password)) = (find("CMG"), find("DPB")) else { return true };
    state.len() != 4 || state.iter().any(|b| *b != 0) || password != [0]
}

/// 設定の値の、簡単な隠し方を戻す（MS-OVBA 2.4.3.3）。
fn unlock(text: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(text).ok()?;
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect();
    let bytes = bytes?;
    let [seed, version, key, rest @ ..] = bytes.as_slice() else { return None };
    if version ^ seed != 2 {
        return None;
    }
    let mut plain = key ^ seed;
    let (mut before, mut last) = (*version, *key);
    let mut out = Vec::with_capacity(rest.len());
    for byte in rest {
        plain = byte ^ before.wrapping_add(plain);
        (before, last) = (last, *byte);
        out.push(plain);
    }
    let ignored = usize::from((seed & 6) / 2);
    let body = out.get(ignored..)?;
    let (length, data) = body.split_at_checked(4)?;
    let length = u32::from_le_bytes(length.try_into().ok()?) as usize;
    (data.len() == length).then(|| data.to_vec())
}

// ---- 圧縮（MS-OVBA 2.4.1） ----

pub(crate) fn decompress(packed: &[u8], left: &mut usize) -> Result<Vec<u8>> {
    const BROKEN: Error = Error::Damaged("圧縮が壊れています");
    let Some((1, mut rest)) = packed.split_first().map(|(sign, rest)| (*sign, rest)) else {
        return Err(BROKEN);
    };
    let mut out: Vec<u8> = Vec::new();
    while let Some((header, body)) = rest.split_at_checked(2) {
        let header = u16::from_le_bytes([header[0], header[1]]);
        if header >> 12 & 7 != 3 {
            // 終わりの後の詰め物。1つも読めていなければ、壊れている。
            if out.is_empty() {
                return Err(BROKEN);
            }
            break;
        }
        let size = usize::from(header & 0x0FFF) + 1;
        let chunk = &body[..size.min(body.len())];
        rest = &body[chunk.len()..];
        let start = out.len();
        if header >> 15 == 0 {
            out.extend_from_slice(chunk);
        } else {
            unpack(chunk, &mut out, start).ok_or(BROKEN)?;
        }
        *left = left.checked_sub(out.len() - start).ok_or(Error::TooBig)?;
    }
    Ok(out)
}

fn unpack(chunk: &[u8], out: &mut Vec<u8>, start: usize) -> Option<()> {
    let mut bytes = chunk.iter().copied();
    while let Some(flags) = bytes.next() {
        for bit in 0..8 {
            let Some(byte) = bytes.next() else { return Some(()) };
            if flags >> bit & 1 == 0 {
                out.push(byte);
            } else {
                let token = u16::from_le_bytes([byte, bytes.next()?]);
                let done = out.len() - start;
                // 4096 バイトまでしか入らないので、桁は 4〜12 になる。
                let bits = (usize::BITS - done.checked_sub(1)?.leading_zeros()).clamp(4, 12);
                let mask = 0xFFFF_u16 >> bits;
                let length = usize::from(token & mask) + 3;
                let back = usize::from(token >> (16 - bits)) + 1;
                if back > done {
                    return None;
                }
                for _ in 0..length {
                    out.push(out[out.len() - back]);
                }
            }
            if out.len() - start > 4096 {
                return None;
            }
        }
    }
    Some(())
}

// ---- 目次 ----

#[derive(Default)]
struct Entry {
    name: String,
    stream: String,
    offset: usize,
    standard: bool,
}

fn read_dir(dir: &[u8]) -> Result<(&'static Encoding, Vec<Entry>)> {
    const BROKEN: Error = Error::Damaged("目次が壊れています");
    let mut charset = encoding_rs::WINDOWS_1252;
    let mut all = Vec::new();
    let mut entry: Option<Entry> = None;
    let mut rest = dir;
    while let Some((head, body)) = rest.split_at_checked(6) {
        let id = u16::from_le_bytes([head[0], head[1]]);
        let size = u32::from_le_bytes([head[2], head[3], head[4], head[5]]) as usize;
        // 版の記録だけは、書かれた大きさと実際の大きさが違う。
        let size = if id == 0x0009 { 6 } else { size };
        let (data, next) = body.split_at_checked(size).ok_or(BROKEN)?;
        rest = next;
        let text = || charset.decode_without_bom_handling(data).0.into_owned();
        let wide = || {
            let units: Vec<u16> =
                data.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
            String::from_utf16_lossy(&units)
        };
        match (id, &mut entry) {
            (0x0003, _) if size == 2 => {
                charset = charset_of(u16::from_le_bytes([data[0], data[1]]))
            }
            (0x0019, _) => {
                if all.len() == MAX_MODULES {
                    return Err(Error::TooBig);
                }
                all.extend(entry.take());
                entry = Some(Entry { name: text(), ..Entry::default() });
            }
            (0x0047, Some(entry)) if size > 0 => entry.name = wide(),
            (0x001A, Some(entry)) => entry.stream = text(),
            (0x0032, Some(entry)) if size > 0 => entry.stream = wide(),
            (0x0031, Some(entry)) => {
                let offset = data.try_into().map_err(|_| BROKEN)?;
                entry.offset = u32::from_le_bytes(offset) as usize;
            }
            (0x0021, Some(entry)) => entry.standard = true,
            (0x0010, _) => break,
            _ => {}
        }
    }
    all.extend(entry);
    Ok((charset, all))
}

/// VBA のコードページの番号から、文字コードを選ぶ。
fn charset_of(page: u16) -> &'static Encoding {
    let label = match page {
        932 | 10001 => "shift_jis",
        936 => "gbk",
        949 => "euc-kr",
        950 => "big5",
        874 => "windows-874",
        1250 => "windows-1250",
        1251 => "windows-1251",
        1253 => "windows-1253",
        1254 => "windows-1254",
        1255 => "windows-1255",
        1256 => "windows-1256",
        1257 => "windows-1257",
        1258 => "windows-1258",
        10000 => "macintosh",
        65001 => "utf-8",
        _ => "windows-1252",
    };
    Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unpacked(bytes: &[u8]) -> Result<Vec<u8>> {
        decompress(bytes, &mut { MAX_BYTES })
    }

    /// MS-OVBA の 3.2 に載っている例。
    #[test]
    fn the_examples_of_the_specification_are_unpacked() {
        let plain = [
            0x01, 0x19, 0xB0, 0x00, 0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x00, 0x69,
            0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F, 0x70, 0x00, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76,
            0x2E,
        ];
        assert_eq!(unpacked(&plain).unwrap(), b"abcdefghijklmnopqrstuv.");
        let normal = [
            0x01, 0x2F, 0xB0, 0x00, 0x23, 0x61, 0x61, 0x61, 0x62, 0x63, 0x64, 0x65, 0x82, 0x66,
            0x00, 0x70, 0x61, 0x67, 0x68, 0x69, 0x6A, 0x01, 0x38, 0x08, 0x61, 0x6B, 0x6C, 0x00,
            0x30, 0x6D, 0x6E, 0x6F, 0x70, 0x06, 0x71, 0x02, 0x70, 0x04, 0x10, 0x72, 0x73, 0x74,
            0x75, 0x76, 0x10, 0x77, 0x78, 0x79, 0x7A, 0x00, 0x3C,
        ];
        let text = b"#aaabcdefaaaaghijaaaaaklaaamnopqaaaaaaaaaaaarstuvwxyzaaa";
        assert_eq!(unpacked(&normal).unwrap(), text);
        let most = [0x01, 0x03, 0xB0, 0x02, 0x61, 0x45, 0x00];
        assert_eq!(unpacked(&most).unwrap(), [b'a'; 73]);
    }

    #[test]
    fn broken_compression_is_refused() {
        for bad in [&[][..], &[2, 0, 0], &[1, 3, 0xB0, 1, 0x61, 0x45], &[1, 0, 0]] {
            assert!(unpacked(bad).is_err(), "{bad:?}");
        }
        let many: Vec<u8> = std::iter::once(1)
            .chain((0..100).flat_map(|_| [0x03, 0xB0, 0x02, 0x61, 0x45, 0x00]))
            .collect();
        assert_eq!(decompress(&many, &mut 1000), Err(Error::TooBig));
    }

    #[test]
    fn protection_is_noticed_even_when_unsure() {
        // MS-OVBA の 3.1 にある、保護されていない例。
        let open = "CMG=\"0705D8E3D8EDDBF1DBF1DBF1DBF1\"\r\nDPB=\"0E0CD1ECDFF4E7F5E7F5E7\"\r\n";
        assert!(!is_protected(open.as_bytes()));
        assert!(is_protected(open.replace("DPB", "DPx").as_bytes()));
        assert!(is_protected(open.replace("0E0CD1", "0E0CD2").as_bytes()));
        assert!(is_protected(b""));
    }
}
