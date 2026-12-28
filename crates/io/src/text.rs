//! 文字コードの判定と変換（P6）。

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{EUC_JP, Encoding, SHIFT_JIS, UTF_8, UTF_16BE, UTF_16LE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Charset {
    pub encoding: &'static Encoding,
    /// 先頭の印（BOM）の有無。
    pub bom: bool,
}

impl Charset {
    pub const UTF8: Self = Self { encoding: UTF_8, bom: false };
    pub const UTF8_BOM: Self = Self { encoding: UTF_8, bom: true };
    pub const SHIFT_JIS: Self = Self { encoding: SHIFT_JIS, bom: false };
    pub const EUC_JP: Self = Self { encoding: EUC_JP, bom: false };
    pub const UTF16LE: Self = Self { encoding: UTF_16LE, bom: true };
    pub const UTF16BE: Self = Self { encoding: UTF_16BE, bom: true };

    /// 選び直すときの候補。
    pub const CHOICES: [Self; 6] =
        [Self::UTF8, Self::UTF8_BOM, Self::SHIFT_JIS, Self::EUC_JP, Self::UTF16LE, Self::UTF16BE];

    pub fn name(self) -> &'static str {
        if self == Self::UTF8_BOM { "UTF-8（BOM 付き）" } else { self.encoding.name() }
    }

    pub(crate) fn from_label(label: &str, bom: bool) -> Option<Self> {
        Some(Self { encoding: Encoding::for_label(label.as_bytes())?, bom })
    }

    pub fn detect(bytes: &[u8]) -> Self {
        if let Some((encoding, _)) = Encoding::for_bom(bytes) {
            return Self { encoding, bom: true };
        }
        // BOM のない UTF-16 は、英数字と区切りの片側が0になる。
        let head = &bytes[..bytes.len().min(4096) & !1];
        let zeros = |from: usize| head.iter().skip(from).step_by(2).filter(|b| **b == 0).count();
        let (even, odd) = (zeros(0), zeros(1));
        if odd * 20 > head.len() && even == 0 {
            return Self { encoding: UTF_16LE, bom: false };
        }
        if even * 20 > head.len() && odd == 0 {
            return Self { encoding: UTF_16BE, bom: false };
        }
        // ISO-2022-JP は ASCII の範囲だけで書かれるので、UTF-8 として正しく見える。
        if !bytes.contains(&0x1B) && std::str::from_utf8(bytes).is_ok() {
            return Self::UTF8;
        }
        let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
        detector.feed(bytes, true);
        Self { encoding: detector.guess(Some(b"jp"), Utf8Detection::Allow), bom: false }
    }

    /// 文字にする。2つめの値は、読めない部分があったか。
    pub fn decode(self, bytes: &[u8]) -> (String, bool) {
        let bytes = match Encoding::for_bom(bytes) {
            Some((encoding, length)) if encoding == self.encoding => &bytes[length..],
            _ => bytes,
        };
        let (text, broken) = self.encoding.decode_without_bom_handling(bytes);
        (text.into_owned(), broken)
    }

    /// 文字コードに直して足す。書けない文字があれば `false` を返し、何も足さない。
    pub fn encode(self, text: &str, out: &mut Vec<u8>) -> bool {
        if self.encoding == UTF_8 {
            out.extend_from_slice(text.as_bytes());
        } else if self.encoding == UTF_16LE {
            out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        } else if self.encoding == UTF_16BE {
            out.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        } else {
            let (bytes, _, lost) = self.encoding.encode(text);
            if lost {
                return false;
            }
            out.extend_from_slice(&bytes);
        }
        true
    }

    pub(crate) fn mark(self) -> &'static [u8] {
        match self.encoding {
            _ if !self.bom => b"",
            e if e == UTF_8 => b"\xEF\xBB\xBF",
            e if e == UTF_16LE => b"\xFF\xFE",
            e if e == UTF_16BE => b"\xFE\xFF",
            _ => b"",
        }
    }
}
