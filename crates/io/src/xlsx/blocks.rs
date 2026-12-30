//! `<sheetData>` の中を、行の切れ目で分けて並べて読む。
//!
//! 展開した文字を約1 MB ずつ、最後の `</row>` で切り、いくつかのスレッドで行にする。
//! 切れ目を文字の並びだけでは決められない書き方（注釈や CDATA、行を包む要素など）が
//! 出てきたら、そこから後ろは、1つずつ順に読む。どちらで読んでも、結果は同じになる。

use std::collections::VecDeque;
use std::io::{BufRead, Read};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};

use quick_xml::Reader;

use super::cells::{RawRow, Rows};
use crate::error::{Error, Result};

/// 1つの区切りの大きさ。テストでは、短い表でも何度も切れるようにする。
const BLOCK: usize = if cfg!(test) { 1 << 14 } else { 1 << 20 };
/// これより長く `</row>` が出てこなければ、順に読む。
const LONGEST: usize = BLOCK * 16;
/// 解析に使うスレッドの上限。
const MOST_THREADS: usize = 8;

/// 読みすぎた分を戻せる入力。
pub struct Feed<R> {
    front: Vec<u8>,
    at: usize,
    inner: R,
}

impl<R: BufRead> Feed<R> {
    pub fn new(inner: R) -> Self {
        Self { front: Vec::new(), at: 0, inner }
    }

    fn put_back(&mut self, mut bytes: Vec<u8>) {
        bytes.extend_from_slice(&self.front[self.at..]);
        (self.front, self.at) = (bytes, 0);
    }
}

impl<R: BufRead> Read for Feed<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let found = self.fill_buf()?;
        let length = found.len().min(out.len());
        out[..length].copy_from_slice(&found[..length]);
        self.consume(length);
        Ok(length)
    }
}

impl<R: BufRead> BufRead for Feed<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.at < self.front.len() {
            return Ok(&self.front[self.at..]);
        }
        self.inner.fill_buf()
    }

    fn consume(&mut self, length: usize) {
        if self.at < self.front.len() {
            self.at += length;
            if self.at == self.front.len() {
                (self.front, self.at) = (Vec::new(), 0);
            }
        } else {
            self.inner.consume(length);
        }
    }
}

enum Parsed {
    Rows(Vec<RawRow>),
    /// 最初の行に番号がない。前の行の番号がわかってから読む。
    Unnumbered,
    /// 切り方が悪かったか、ファイルが壊れている。順に読んで確かめる。
    Failed,
}

/// 渡した文字と、その中の行。
type Answer = (String, Parsed);
type Job = (String, SyncSender<Answer>);

/// `<sheetData>` の中の行。始まりのタグを読んだ直後から使い、終わりのタグまで読む。
pub struct RowStream<'a, R> {
    rows: Rows<'a, Feed<R>>,
    keep: bool,
    /// 終わりのタグの、`>` より前の部分。
    end_of_sheet: String,
    end_of_row: String,
    /// 切ったあとの残り。
    rest: Vec<u8>,
    ready: std::vec::IntoIter<RawRow>,
    waiting: VecDeque<Receiver<Answer>>,
    workers: Option<(Sender<Job>, usize)>,
    /// もう分けない。残りは順に読む。
    serial: bool,
}

impl<'a, R: BufRead> RowStream<'a, R> {
    /// `name` は、`<sheetData>` の書いてあるとおりの名前（接頭辞を含む）。
    pub fn new(reader: &'a mut Reader<Feed<R>>, name: &str, keep: bool) -> Self {
        let prefix = name.strip_suffix("sheetData").unwrap_or_default();
        Self {
            rows: Rows::new(reader, keep),
            keep,
            end_of_sheet: format!("</{name}"),
            end_of_row: format!("</{prefix}row>"),
            rest: Vec::new(),
            ready: Vec::new().into_iter(),
            waiting: VecDeque::new(),
            workers: None,
            serial: false,
        }
    }

    pub fn next(&mut self) -> Result<Option<RawRow>> {
        loop {
            if let Some(row) = self.ready.next() {
                return Ok(Some(row));
            }
            self.read_ahead()?;
            let Some(answer) = self.waiting.pop_front() else {
                return self.rows.next();
            };
            let lost = |_| Error::Damaged("行の読み取りが途中で止まりました".into());
            let (mut text, mut parsed) = answer.recv().map_err(lost)?;
            if matches!(parsed, Parsed::Unnumbered) {
                (text, parsed) = parse(text, self.rows.last, true, self.keep);
            }
            let Parsed::Rows(rows) = parsed else {
                // この区切りから後ろを、まとめて入力へ戻す。
                let mut bytes = text.into_bytes();
                for answer in std::mem::take(&mut self.waiting) {
                    bytes.extend_from_slice(answer.recv().map_err(lost)?.0.as_bytes());
                }
                bytes.append(&mut self.rest);
                self.rows.reader.get_mut().put_back(bytes);
                self.serial = true;
                continue;
            };
            if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
                if first.number <= self.rows.last {
                    return Err(Error::Damaged("行の番号が正しくありません".into()));
                }
                self.rows.last = last.number;
            }
            self.ready = rows.into_iter();
        }
    }

    /// 手の空いたスレッドに、先の行を渡しておく。
    fn read_ahead(&mut self) -> Result<()> {
        loop {
            let most = self.workers.as_ref().map_or(1, |(_, count)| count * 2);
            if self.serial || self.waiting.len() >= most {
                return Ok(());
            }
            let Some(text) = self.cut()? else { continue };
            let (answer, wait) = sync_channel(1);
            self.waiting.push_back(wait);
            if self.serial && self.workers.is_none() {
                // 1つで足りる小さな表では、スレッドを作らない。
                let _ = answer.send(parse(text, 0, false, self.keep));
                continue;
            }
            let keep = self.keep;
            let (jobs, _) = self.workers.get_or_insert_with(|| start_workers(keep));
            if let Err(refused) = jobs.send((text, answer)) {
                let (text, answer) = refused.0;
                let _ = answer.send(parse(text, 0, false, keep));
            }
        }
    }

    /// 次の区切り。もう切れなければ `serial` を立て、残りを入力へ戻す。
    fn cut(&mut self) -> Result<Option<String>> {
        let mut bytes = std::mem::take(&mut self.rest);
        let mut target = BLOCK;
        loop {
            let feed = self.rows.reader.get_mut();
            let mut over = false;
            while bytes.len() < target {
                let found = feed.fill_buf()?;
                let length = found.len();
                if length == 0 {
                    over = true;
                    break;
                }
                bytes.extend_from_slice(found);
                feed.consume(length);
            }
            // 文字の途中で終わっていれば、その手前までを見る。
            let valid = match std::str::from_utf8(&bytes) {
                Ok(text) => text,
                Err(error) if error.error_len().is_none() => {
                    std::str::from_utf8(&bytes[..error.valid_up_to()]).unwrap_or_default()
                }
                Err(_) => "",
            };
            let end = valid.contains(&self.end_of_sheet).then(|| valid.find(&self.end_of_sheet));
            let end = end.flatten();
            let text = &valid[..end.unwrap_or(valid.len())];
            let plain = !valid.is_empty() && !text.contains("<!") && !text.contains("<?");
            let at = match end {
                Some(end) => Some(end),
                None => text.rfind(&self.end_of_row).map(|at| at + self.end_of_row.len()),
            };
            match at {
                Some(at) if plain => {
                    let rest = bytes.split_off(at);
                    if end.is_some() {
                        self.serial = true;
                        self.rows.reader.get_mut().put_back(rest);
                    } else {
                        self.rest = rest;
                    }
                    // `at` は、確かめた文字の切れ目にある。
                    let text = String::from_utf8(bytes)
                        .map_err(|_| Error::Damaged("文字コードが UTF-8 ではありません".into()))?;
                    return Ok(Some(text));
                }
                None if plain && !over && bytes.len() < LONGEST => target = bytes.len() + BLOCK,
                _ => {
                    self.serial = true;
                    self.rows.reader.get_mut().put_back(bytes);
                    return Ok(None);
                }
            }
        }
    }
}

fn start_workers(keep: bool) -> (Sender<Job>, usize) {
    let count = std::thread::available_parallelism().map_or(2, usize::from).clamp(1, MOST_THREADS);
    let (jobs, wait) = channel::<Job>();
    let wait = Arc::new(Mutex::new(wait));
    for _ in 0..count {
        let wait = wait.clone();
        std::thread::spawn(move || {
            loop {
                let job = wait.lock().map(|wait| wait.recv());
                // 読むのをやめると、送る側がなくなって終わる。
                let Ok(Ok((text, answer))) = job else { return };
                let _ = answer.send(parse(text, 0, false, keep));
            }
        });
    }
    (jobs, count)
}

/// 切った文字の中の行を、すべて読む。`last` は、前の行の番号。`known` なら、それを使ってよい。
fn parse(text: String, last: u32, known: bool, keep: bool) -> Answer {
    let mut found = Vec::new();
    let parsed = {
        let mut reader = Reader::from_reader(text.as_bytes());
        let mut rows = Rows::part(&mut reader, last, keep);
        loop {
            let row = rows.next();
            // 番号がわからないと、セルの番地が合わずに失敗することもある。
            if found.is_empty() && !known && !rows.numbered {
                break Parsed::Unnumbered;
            }
            match row {
                Ok(Some(row)) => found.push(row),
                Ok(None) => break Parsed::Rows(found),
                Err(_) => break Parsed::Failed,
            }
        }
    };
    (text, parsed)
}

#[cfg(test)]
mod tests {
    use quick_xml::events::Event;

    use super::*;

    /// 分けて読んだ結果と、続きのタグの名前。
    fn read(text: &str, keep: bool) -> Result<(String, String)> {
        let mut reader = Reader::from_reader(Feed::new(text.as_bytes()));
        let mut buffer = Vec::new();
        let name = loop {
            buffer.clear();
            if let Event::Start(start) = reader.read_event_into(&mut buffer)?
                && start.local_name().as_ref() == "sheetData"
            {
                break start.name().as_ref().to_owned();
            }
        };
        let mut rows = RowStream::new(&mut reader, &name, keep);
        let mut found = String::new();
        while let Some(row) = rows.next()? {
            found += &format!("{row:?}\n");
        }
        buffer.clear();
        let next = format!("{:?}", reader.read_event_into(&mut buffer)?);
        Ok((found, next))
    }

    /// 1つずつ順に読んだ結果。
    fn plain(text: &str, keep: bool) -> String {
        let start = text.find("sheetData>").unwrap() + "sheetData>".len();
        let mut reader = Reader::from_reader(&text.as_bytes()[start..]);
        reader.config_mut().check_end_names = false;
        reader.config_mut().allow_unmatched_ends = true;
        let mut rows = Rows::new(&mut reader, keep);
        let mut found = String::new();
        while let Some(row) = rows.next().unwrap() {
            found += &format!("{row:?}\n");
        }
        found
    }

    fn sheet(prefix: &str, rows: impl Iterator<Item = String>) -> String {
        let rows: String = rows.collect();
        format!(
            "<{prefix}sheet><{prefix}sheetData>{rows}</{prefix}sheetData><after/></{prefix}sheet>"
        )
    }

    #[test]
    fn blocks_give_the_same_rows() {
        let row = |p: &str, n: u32| {
            format!(
                "<{p}row r=\"{n}\" ht=\"20\"><{p}c r=\"A{n}\" s=\"1\"><{p}v>{n}</{p}v></{p}c>\
                 <{p}c r=\"C{n}\" t=\"inlineStr\"><{p}is><{p}t>名前 &amp; {n}</{p}t></{p}is></{p}c>\
                 <{p}c r=\"D{n}\"><{p}f>A{n}&lt;1</{p}f><{p}v>0</{p}v></{p}c></{p}row>"
            )
        };
        let many = 3_000;
        for text in [
            sheet("", std::iter::empty()),
            sheet("", (1..4).map(|n| row("", n))),
            sheet("", (1..many).map(|n| row("", n))),
            sheet("x:", (1..many).map(|n| row("x:", n * 2))),
            // 番号のない行。
            sheet(
                "",
                (1..many).map(|n| {
                    row("", n)
                        .replace(&format!(" r=\"{n}\" ht"), " ht")
                        .replace(&format!("A{n}\" s"), "A1\" s")
                        .split("<c")
                        .next()
                        .unwrap()
                        .to_owned()
                        + "<c><v>1</v></c></row>"
                }),
            ),
            // 行には番号がなく、セルには番地がある。
            sheet("", (1..many).map(|n| row("", n).replace(&format!("<row r=\"{n}\""), "<row"))),
            // 行を包む要素がある。
            sheet(
                "",
                (1..many).map(|n| match n {
                    2_000 => "<mc:A><mc:B>".to_owned() + &row("", n),
                    2_900 => row("", n) + "</mc:B></mc:A>",
                    _ => row("", n),
                }),
            ),
            // 行の中に、同じ名前の要素がある。
            sheet(
                "",
                (1..many).map(|n| {
                    let inner = "<c><x><row><y>あ</y></row></x></c>".repeat(3);
                    format!("<row r=\"{n}\">{inner}</row>")
                }),
            ),
            // 途中に注釈と CDATA がある。
            sheet(
                "",
                (1..many).map(|n| row("", n) + if n == 2_000 { "<!-- </row> -->" } else { "" }),
            ),
            sheet(
                "",
                (1..many).map(|n| {
                    if n % 900 == 0 {
                        format!("<row r=\"{n}\"><c><v><![CDATA[</row></sheetData>]]></v></c></row>")
                    } else {
                        row("", n)
                    }
                }),
            ),
            // 中身のない行が続く。
            sheet("", (1..20_000).map(|n| format!("<row r=\"{n}\" ht=\"30\"/>"))),
        ] {
            for keep in [false, true] {
                let (found, next) = read(&text, keep).unwrap();
                assert!(found == plain(&text, keep), "{}", &text[..text.len().min(300)]);
                assert!(next.contains("after"), "{next}");
            }
        }
    }

    #[test]
    fn broken_sheets_are_refused() {
        let rows = |n: u32| format!("<row r=\"{n}\"><c><v>{}</v></c></row>", "1".repeat(60));
        let good = sheet("", (1..4_000).map(rows));
        for text in [
            good.replace("<row r=\"3000\">", "<row r=\"5\">"),
            good.replace("<row r=\"3000\"><c>", "<row r=\"3000\">"),
            good[..good.len() / 2].to_owned(),
            good.replace("</sheetData><after/></sheet>", ""),
        ] {
            assert!(read(&text, false).is_err());
        }
    }
}
