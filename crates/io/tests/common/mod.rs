//! テスト用の xlsx。Excel が書くものに合わせて、部品を手で書いてある。
#![allow(dead_code)]

use std::io::{Cursor, Read, Write};
use std::path::PathBuf;

use rust_crisp_sheet_core::{Book, Pos};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

pub const PARTS: &[(&str, &str)] = &[
    ("[Content_Types].xml", include_str!("parts/content_types.xml")),
    ("_rels/.rels", include_str!("parts/root.rels")),
    ("xl/workbook.xml", include_str!("parts/workbook.xml")),
    ("xl/_rels/workbook.xml.rels", include_str!("parts/workbook.rels")),
    ("xl/styles.xml", include_str!("parts/styles.xml")),
    ("xl/sharedStrings.xml", include_str!("parts/strings.xml")),
    ("xl/worksheets/sheet1.xml", include_str!("parts/sheet1.xml")),
    ("xl/worksheets/_rels/sheet1.xml.rels", include_str!("parts/sheet1.rels")),
    ("xl/worksheets/sheet2.xml", include_str!("parts/sheet2.xml")),
    ("xl/tables/table1.xml", include_str!("parts/table1.xml")),
    ("xl/drawings/drawing1.xml", include_str!("parts/drawing1.xml")),
    ("xl/drawings/_rels/drawing1.xml.rels", include_str!("parts/drawing1.rels")),
    ("xl/charts/chart1.xml", include_str!("parts/chart1.xml")),
    ("xl/externalLinks/externalLink1.xml", include_str!("parts/external1.xml")),
    ("xl/externalLinks/_rels/externalLink1.xml.rels", include_str!("parts/external1.rels")),
    ("xl/calcChain.xml", include_str!("parts/calc_chain.xml")),
    ("xl/unknown/future.bin", "この部品の中身は、誰も知らない"),
];

pub fn pack(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

pub fn sample() -> Vec<u8> {
    pack(PARTS)
}

/// 1つの部品だけを書き換えた xlsx。
pub fn sample_with(part: &str, from: &str, to: &str) -> Vec<u8> {
    let changed: Vec<(&str, String)> = PARTS
        .iter()
        .map(|(name, text)| {
            if *name != part {
                return (*name, (*text).to_owned());
            }
            assert!(text.contains(from), "{part} に {from} がない");
            (*name, text.replace(from, to))
        })
        .collect();
    let parts: Vec<(&str, &str)> = changed.iter().map(|(n, t)| (*n, t.as_str())).collect();
    pack(&parts)
}

pub fn names(bytes: &[u8]) -> Vec<String> {
    let zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    zip.file_names().map(|name| name.unwrap().into_owned()).collect()
}

pub fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut text = String::new();
    zip.by_name(name).unwrap().read_to_string(&mut text).unwrap();
    text
}

/// 見える内容のすべて。シートごとに、場所・数式・値・表示形式を並べる。
pub fn dump(book: &Book) -> Vec<String> {
    let mut lines = Vec::new();
    for (sheet, name) in book.sheet_names().enumerate() {
        lines.push(format!("[{name}]"));
        book.visit_rows(sheet, |row, cells| {
            for used in cells {
                let at = Pos::new(row, used.column);
                let formula = book.formula(sheet, at);
                let format = &used.cell.format;
                lines.push(format!("{at} {formula:?} {:?} {format:?}", book.value(sheet, at)));
            }
            true
        });
    }
    // 消えた参照の前のシート名は、あってもなくても同じ意味。
    for line in lines.iter_mut().filter(|line| line.contains("!#REF!")) {
        for name in book.sheet_names() {
            *line = line.replace(&format!("'{name}'!#REF!"), "#REF!");
            *line = line.replace(&format!("{name}!#REF!"), "#REF!");
        }
    }
    lines
}

/// テストごとのフォルダ。終わったら消す。
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("te-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
