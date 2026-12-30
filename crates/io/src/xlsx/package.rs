//! xlsx の入れ物（zip）と、部品どうしのつながり。

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Cursor, Read, Seek, Write};
use std::sync::Arc;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::xml::{Document, Element, Node};
use crate::error::{Error, Result};

pub type Bytes = Arc<[u8]>;

const MAX_PARTS: usize = 20_000;
/// 展開した後の、全体の大きさの上限。
const MAX_TOTAL: u64 = 4 << 30;
/// まとめて読む部品の、展開した後の大きさの上限。
const MAX_PART: u64 = 512 << 20;

pub struct Package {
    zip: ZipArchive<Cursor<Bytes>>,
    /// 小文字にした部品の名前から、番号と、書いてあるとおりの名前を引く。
    names: BTreeMap<String, (usize, String)>,
}

/// 部品から部品へのつながり。
#[derive(Clone, Debug)]
pub struct Relation {
    pub id: String,
    /// 種類の URL の、最後の部分（`worksheet` など）。
    pub kind: String,
    /// 指している部品。外のファイルなら `None`。
    pub target: Option<String>,
}

impl Package {
    pub fn open(bytes: Bytes) -> Result<Self> {
        if bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
            return Err(Error::Unsupported(
                "パスワードで保護されたファイルか、古い形式（.xls）です。\
                 Excel で保護を外すか、.xlsx で保存し直してください",
            ));
        }
        if !bytes.starts_with(b"PK") {
            return Err(Error::Unsupported("Excel のファイル（.xlsx）ではありません"));
        }
        let mut zip = ZipArchive::new(Cursor::new(bytes))?;
        if zip.len() > MAX_PARTS {
            return Err(Error::TooBig("中の部品が多すぎます"));
        }
        let mut names = BTreeMap::new();
        let mut total = 0u64;
        for index in 0..zip.len() {
            let file = zip.by_index_raw(index)?;
            let name = file.name()?.replace('\\', "/");
            let (size, packed) = (file.size(), file.compressed_size().max(1));
            total = total.saturating_add(size);
            // 小さく圧縮され、展開すると巨大になるファイルを断る。
            if total > MAX_TOTAL || (size > 64 << 20 && size / packed > 250) {
                return Err(Error::TooBig("展開すると巨大になるファイルです"));
            }
            if !name.ends_with('/') {
                let name = name.trim_start_matches('/').to_owned();
                names.entry(name.to_lowercase()).or_insert((index, name));
            }
        }
        Ok(Self { zip, names })
    }

    pub fn has(&self, name: &str) -> bool {
        self.names.contains_key(&name.to_lowercase())
    }

    /// 部品の名前。書いてあるとおりの大文字と小文字で返す。
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.values().map(|(_, name)| name.as_str())
    }

    pub fn stream(&mut self, name: &str) -> Result<impl BufRead + '_> {
        let Some((index, _)) = self.names.get(&name.to_lowercase()) else {
            return Err(Error::Damaged(format!("{name} がありません")));
        };
        let file = self.zip.by_index(*index)?;
        // 書いてある大きさより長く続くデータは、読まない。
        let size = file.size();
        Ok(BufReader::with_capacity(1 << 16, file.take(size)))
    }

    /// 画像など、文字ではない部品。
    pub fn read_bytes(&mut self, name: &str) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.stream(name)?.take(MAX_PART + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_PART {
            return Err(Error::TooBig("中の部品が大きすぎます"));
        }
        Ok(bytes)
    }

    pub fn read(&mut self, name: &str) -> Result<String> {
        String::from_utf8(self.read_bytes(name)?)
            .map_err(|_| Error::Damaged(format!("{name} の文字コードが UTF-8 ではありません")))
    }

    pub fn document(&mut self, name: &str) -> Result<Document> {
        Document::parse(&self.read(name)?)
    }

    /// `part` からのつながり。`part` が空なら、全体の入り口。
    pub fn relations(&mut self, part: &str) -> Result<Vec<Relation>> {
        let name = relations_name(part);
        if !self.has(&name) {
            return Ok(Vec::new());
        }
        let document = self.document(&name)?;
        Ok(relations_of(part, &document.root))
    }

    pub fn copy_to<W: Write + Seek>(&mut self, name: &str, out: &mut ZipWriter<W>) -> Result<()> {
        let Some((index, _)) = self.names.get(&name.to_lowercase()) else { return Ok(()) };
        let file = self.zip.by_index_raw(*index)?;
        out.raw_copy_file(file)?;
        Ok(())
    }
}

pub fn relations_of(part: &str, root: &Element) -> Vec<Relation> {
    root.elements()
        .filter(|element| element.local() == "Relationship")
        .filter_map(|element| {
            let target = element.attr("Target")?;
            let outside = element.attr("TargetMode").is_some_and(|mode| mode == "External");
            Some(Relation {
                id: element.attr("Id")?,
                kind: element.attr("Type")?.rsplit('/').next()?.to_owned(),
                target: (!outside).then(|| resolve(part, &target)),
            })
        })
        .collect()
}

/// `xl/workbook.xml` のつながりは `xl/_rels/workbook.xml.rels` にある。
pub fn relations_name(part: &str) -> String {
    match part.rsplit_once('/') {
        Some((folder, file)) => format!("{folder}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    }
}

/// `part` から見た `target` を、全体での名前にする。
fn resolve(part: &str, target: &str) -> String {
    let target = target.split('#').next().unwrap_or(target).replace('\\', "/");
    if let Some(whole) = target.strip_prefix('/') {
        return whole.to_owned();
    }
    let mut folders: Vec<&str> = part.split('/').collect();
    folders.pop();
    for step in target.split('/') {
        match step {
            "" | "." => {}
            ".." => {
                folders.pop();
            }
            _ => folders.push(step),
        }
    }
    folders.join("/")
}

/// 書き出す部品。
pub struct Changes {
    /// 中身を変えた部品と、新しい部品。
    pub parts: BTreeMap<String, String>,
    /// 新しく足す画像。
    pub pictures: BTreeMap<String, Arc<[u8]>>,
    /// 書かない部品（小文字）。
    pub dropped: HashSet<String>,
}

impl Changes {
    pub fn new() -> Self {
        Self { parts: BTreeMap::new(), pictures: BTreeMap::new(), dropped: HashSet::new() }
    }

    /// 今の内容。変えていれば変えた後のもの。
    pub fn read(&self, package: &mut Package, name: &str) -> Result<Option<String>> {
        if let Some(text) = self.parts.get(name) {
            return Ok(Some(text.clone()));
        }
        if package.has(name) { package.read(name).map(Some) } else { Ok(None) }
    }

    /// 直しても同じ内容になった部品は、元のまま写す。
    pub fn forget_unchanged(&mut self, package: &mut Package) -> Result<()> {
        let names: Vec<String> = self.parts.keys().filter(|n| package.has(n)).cloned().collect();
        for name in names {
            let Ok(before) = package.read(&name) else { continue };
            let same = Document::parse(&before).is_ok_and(|old| old.write() == self.parts[&name]);
            if same || before == self.parts[&name] {
                self.parts.remove(&name);
            }
        }
        Ok(())
    }

    /// 入り口からたどれる部品（小文字）。
    fn reachable(&self, package: &mut Package, changed: bool) -> Result<HashSet<String>> {
        let mut found = HashSet::new();
        let mut waiting = vec![String::new()];
        while let Some(part) = waiting.pop() {
            let name = relations_name(&part);
            let text = if changed {
                self.read(package, &name)?
            } else if package.has(&name) {
                Some(package.read(&name)?)
            } else {
                None
            };
            let Some(text) = text else { continue };
            for relation in relations_of(&part, &Document::parse(&text)?.root) {
                if let Some(target) = relation.target
                    && found.insert(target.to_lowercase())
                {
                    waiting.push(target);
                }
            }
        }
        Ok(found)
    }

    /// 消したシートだけが使っていた部品を外す。残すと、消した内容がファイルに残る。
    pub fn drop_unreachable(&mut self, package: &mut Package) -> Result<()> {
        let before = self.reachable(package, false)?;
        let after = self.reachable(package, true)?;
        for name in before.difference(&after) {
            self.dropped.insert(relations_name(name));
            self.dropped.insert(name.clone());
        }
        Ok(())
    }

    /// 部品の種類の一覧を、今の部品に合わせる。
    pub fn content_types(
        &mut self,
        package: &mut Package,
        added: &[(String, &'static str)],
    ) -> Result<()> {
        const NAME: &str = "[Content_Types].xml";
        let mut document = package.document(NAME)?;
        document.root.retain(|element| {
            element.attr("PartName").is_none_or(|name| {
                !self.dropped.contains(&name.trim_start_matches('/').to_lowercase())
            })
        });
        let name = document.root.sibling_name("Override");
        for (part, kind) in added {
            let element =
                Element::new(&name).with("PartName", &format!("/{part}")).with("ContentType", kind);
            document.root.children.push(Node::Element(element));
        }
        self.parts.insert(NAME.to_owned(), document.write());
        Ok(())
    }
}

pub fn options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(4))
        .large_file(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_are_resolved() {
        assert_eq!(resolve("xl/worksheets/sheet1.xml", "../drawings/d.xml"), "xl/drawings/d.xml");
        assert_eq!(resolve("xl/workbook.xml", "/xl/styles.xml"), "xl/styles.xml");
        assert_eq!(resolve("", "xl/workbook.xml"), "xl/workbook.xml");
        assert_eq!(resolve("a.xml", "../../../etc"), "etc");
        assert_eq!(relations_name(""), "_rels/.rels");
    }

    fn packed(name: &str, size: usize) -> Bytes {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(name, options()).unwrap();
        for _ in 0..size >> 20 {
            zip.write_all(&vec![b' '; 1 << 20]).unwrap();
        }
        zip.finish().unwrap().into_inner().into()
    }

    #[test]
    fn dangerous_or_foreign_files_are_refused() {
        assert!(matches!(Package::open(packed("a.xml", 80 << 20)), Err(Error::TooBig(_))));
        assert!(Package::open(packed("a.xml", 1 << 20)).is_ok());
        for bytes in [&b""[..], b"hello", b"\xD0\xCF\x11\xE0abc"] {
            assert!(matches!(Package::open(bytes.into()), Err(Error::Unsupported(_))));
        }
        assert!(Package::open(b"PK\x03\x04broken"[..].into()).is_err());
    }
}
