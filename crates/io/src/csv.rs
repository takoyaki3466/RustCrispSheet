//! CSV と TSV の読み書き。編集していない欄は、元の文字のまま書き戻す（P1・P6）。

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use table_editor_core::format::display;
use table_editor_core::input::{Input, exact};
use table_editor_core::load::SheetInput;
use table_editor_core::{Book, Cell, Content, Pos};

use crate::error::{Error, Result, Watch};
use crate::text::Charset;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Newline {
    CrLf,
    Lf,
    Cr,
}

impl Newline {
    pub fn text(self) -> &'static str {
        match self {
            Newline::CrLf => "\r\n",
            Newline::Lf => "\n",
            Newline::Cr => "\r",
        }
    }
}

/// 元のファイルの書き方。保存のときに同じ書き方をする。
#[derive(Clone, Debug, PartialEq)]
pub struct CsvStyle {
    pub charset: Charset,
    pub newline: Newline,
    pub separator: char,
    /// すべての欄を「"」で囲む。
    pub quote_all: bool,
    /// 空の欄も「"」で囲む。
    pub quote_empty: bool,
    /// 最後の行の後ろにも改行がある。
    pub ends_with_newline: bool,
    /// どの行も同じ数の欄を持つとき、右端にある空の列の数。揃っていなければ `None`。
    pub empty_columns: Option<u32>,
    /// 下端にある空の行の数。
    pub empty_rows: u32,
}

impl CsvStyle {
    /// 新しく作るファイルの書き方。Excel でも文字化けしない。
    pub fn new(separator: char) -> Self {
        Self {
            charset: Charset::UTF8_BOM,
            newline: Newline::CrLf,
            separator,
            quote_all: false,
            quote_empty: false,
            ends_with_newline: true,
            empty_columns: Some(0),
            empty_rows: 0,
        }
    }
}

/// 読むときの指定。`None` は自動で決める。
#[derive(Clone, Copy, Debug, Default)]
pub struct CsvChoice {
    pub charset: Option<Charset>,
    pub separator: Option<char>,
}

struct Fields<'a> {
    text: &'a str,
    at: usize,
    separator: u8,
    /// 直前の欄が「"」で囲まれていたか。
    quoted: bool,
    /// 直前の欄が、行の最後だったか。
    row_end: bool,
    newlines: [usize; 3],
    /// 「"」が閉じないまま終わったか。
    unclosed: bool,
}

impl<'a> Fields<'a> {
    fn new(text: &'a str, separator: char) -> Self {
        let separator = separator as u8;
        Self {
            text,
            at: 0,
            separator,
            quoted: false,
            row_end: true,
            newlines: [0; 3],
            unclosed: false,
        }
    }

    /// 次の欄。前の欄が行の最後で、文字が残っていなければ終わり。
    fn next(&mut self) -> Option<Cow<'a, str>> {
        if self.row_end && self.at >= self.text.len() {
            return None;
        }
        let bytes = self.text.as_bytes();
        let mut value = Cow::Borrowed("");
        self.quoted = bytes.get(self.at) == Some(&b'"');
        if self.quoted {
            self.at += 1;
            loop {
                let rest = &self.text[self.at..];
                let Some(end) = rest.find('"') else {
                    push(&mut value, rest);
                    self.at = self.text.len();
                    self.unclosed = true;
                    break;
                };
                push(&mut value, &rest[..end]);
                self.at += end + 1;
                if bytes.get(self.at) != Some(&b'"') {
                    break;
                }
                push(&mut value, "\"");
                self.at += 1;
            }
        }
        // 閉じた「"」の後ろに文字があれば、そのまま続ける。
        let start = self.at;
        let separator = self.separator;
        let end = bytes[start..]
            .iter()
            .position(|b| *b == separator || *b == b'\n' || *b == b'\r')
            .map_or(bytes.len(), |end| start + end);
        push(&mut value, &self.text[start..end]);
        self.at = end;
        self.row_end = true;
        match bytes.get(end) {
            None => {}
            Some(b'\r') if bytes.get(end + 1) == Some(&b'\n') => {
                self.newlines[0] += 1;
                self.at += 2;
            }
            Some(b'\n') => {
                self.newlines[1] += 1;
                self.at += 1;
            }
            Some(b'\r') => {
                self.newlines[2] += 1;
                self.at += 1;
            }
            Some(_) => {
                self.at += 1;
                self.row_end = false;
            }
        }
        Some(value)
    }
}

fn push<'a>(value: &mut Cow<'a, str>, more: &'a str) {
    if value.is_empty() {
        *value = Cow::Borrowed(more);
    } else if !more.is_empty() {
        value.to_mut().push_str(more);
    }
}

/// 最初の行に、いちばん多く現れる区切り。
fn guess_separator(text: &str, usual: char) -> char {
    let count = |separator: char| {
        let mut fields = Fields::new(text, separator);
        let mut count = 0;
        while fields.next().is_some() && !fields.row_end {
            count += 1;
        }
        count
    };
    if count(usual) > 0 {
        return usual;
    }
    [',', '\t', ';']
        .into_iter()
        .map(|separator| (count(separator), separator))
        .rev()
        .max_by_key(|(count, _)| *count)
        .filter(|(count, _)| *count > 0)
        .map_or(usual, |(_, separator)| separator)
}

pub(crate) struct Loaded {
    pub book: Book,
    pub style: CsvStyle,
    pub notes: Vec<String>,
}

pub(crate) fn read(
    bytes: &[u8],
    sheet: &str,
    usual: char,
    choice: CsvChoice,
    watch: &Watch,
) -> Result<Loaded> {
    let charset = choice.charset.unwrap_or_else(|| Charset::detect(bytes));
    let mut notes = Vec::new();
    let (text, broken) = charset.decode(bytes);
    if broken {
        notes.push(format!(
            "{} として読めない文字がありました。文字コードを選び直してください",
            charset.name()
        ));
    }
    watch.step(0.1)?;
    let separator = choice.separator.unwrap_or_else(|| guess_separator(&text, usual));

    // 1回目：大きさと書き方を調べる。
    let mut fields = Fields::new(&text, separator);
    let (mut rows, mut columns, mut used_rows, mut used_columns) = (0u32, 0, 0, 0);
    let (mut even, mut quote_all, mut any) = (true, true, false);
    let (mut quote_empty, mut any_empty) = (true, false);
    let mut column = 0u32;
    let mut filled = 0u64;
    while let Some(value) = fields.next() {
        column += 1;
        if !value.is_empty() {
            used_columns = used_columns.max(column);
            used_rows = rows + 1;
            filled += 1;
            quote_all &= fields.quoted;
            any = true;
        } else {
            quote_empty &= fields.quoted;
            any_empty = true;
        }
        if fields.row_end {
            even &= rows == 0 || column == columns;
            columns = columns.max(column);
            rows += 1;
            column = 0;
            if rows.is_multiple_of(65_536) {
                watch.step(0.1 + 0.3 * fields.at as f32 / text.len() as f32)?;
            }
        }
    }
    if rows > table_editor_core::address::MAX_ROWS
        || columns > table_editor_core::address::MAX_COLUMNS
    {
        return Err(Error::TooBig("1,048,576 行、16,384 列まで"));
    }
    if fields.unclosed {
        notes.push("「\"」が閉じていない欄があります。最後の欄に、残りがすべて入っています".into());
    }
    let [crlf, lf, cr] = fields.newlines;
    let newline = match (crlf, lf, cr) {
        (0, 0, 0) => Newline::CrLf,
        _ if crlf >= lf && crlf >= cr => Newline::CrLf,
        _ if lf >= cr => Newline::Lf,
        _ => Newline::Cr,
    };
    if fields.newlines.iter().filter(|count| **count > 0).count() > 1 {
        notes.push("改行の種類が混ざっています。保存すると1種類にそろいます".into());
    }
    let style = CsvStyle {
        charset,
        newline,
        separator,
        quote_all: any && quote_all,
        quote_empty: quote_empty && if any_empty { true } else { any && quote_all },
        ends_with_newline: text.is_empty() || text.ends_with(['\n', '\r']),
        empty_columns: even.then_some(columns - used_columns),
        empty_rows: rows - used_rows,
    };

    // 隙間だらけの表は、値のある所だけを入れる。すべての場所を取ると、メモリが足りなくなる。
    let area = u64::from(used_rows) * u64::from(used_columns);
    if area > 20_000_000 && filled < area / 4 {
        let book = read_sparse(&text, sheet, separator, watch)?;
        return Ok(Loaded { book, style, notes });
    }

    // 2回目：値を入れる。
    let mut fields = Fields::new(&text, separator);
    let mut formats: HashMap<String, Arc<str>> = HashMap::new();
    let mut stopped = None;
    let mut row = 0u32;
    let book = Book::load_rows(sheet, used_columns, |cells| {
        if row == used_rows {
            return false;
        }
        row += 1;
        if row.is_multiple_of(65_536)
            && let Err(error) = watch.step(0.4 + 0.5 * fields.at as f32 / text.len() as f32)
        {
            stopped = Some(error);
            return false;
        }
        while let Some(value) = fields.next() {
            if (cells.len() as u32) < used_columns {
                cells.push(cell(&value, &mut formats));
            }
            if fields.row_end {
                break;
            }
        }
        true
    })?;
    if let Some(error) = stopped {
        return Err(error);
    }
    watch.step(1.)?;
    Ok(Loaded { book, style, notes })
}

fn read_sparse(text: &str, sheet: &str, separator: char, watch: &Watch) -> Result<Book> {
    let mut fields = Fields::new(text, separator);
    let mut formats = HashMap::new();
    let mut input = SheetInput { name: sheet.to_owned(), ..SheetInput::default() };
    let mut at = Pos::new(1, 1);
    while let Some(value) = fields.next() {
        if !value.is_empty() {
            input.cells.push((at, cell(&value, &mut formats)));
        }
        at.column += 1;
        if fields.row_end {
            at = Pos::new(at.row + 1, 1);
            if at.row.is_multiple_of(65_536) {
                watch.step(0.4 + 0.3 * fields.at as f32 / text.len() as f32)?;
            }
        }
    }
    let book = Book::load(vec![input], Vec::new())?;
    watch.step(1.)?;
    Ok(book)
}

fn cell(text: &str, formats: &mut HashMap<String, Arc<str>>) -> Cell {
    match exact(text) {
        Input::Empty => Cell::default(),
        Input::Text(text) => Content::Text(text).into(),
        Input::Bool(on) => Content::Bool(on).into(),
        Input::Formula(text) => Content::Text(text).into(),
        Input::Number { value, format } => Cell {
            content: Content::Number(value),
            format: format.map(|format| match formats.get(&format) {
                Some(known) => known.clone(),
                None => {
                    let shared: Arc<str> = format.as_str().into();
                    formats.insert(format, shared.clone());
                    shared
                }
            }),
        },
    }
}

/// 1枚のシートを書く。数式は、結果の値になる。
pub(crate) fn write(
    book: &Book,
    sheet: usize,
    style: &CsvStyle,
    out: &mut impl Write,
    watch: &Watch,
) -> Result<()> {
    let (mut last_row, mut last_column) = (0, 0);
    // 広い範囲を消した後でも、空の行と列を書かないように、実際の大きさを調べる。
    book.visit_rows(sheet, |row, cells| {
        for used in cells {
            if used.result.is_some() || used.cell.content != Content::Empty {
                last_row = row;
                last_column = last_column.max(used.column);
            }
        }
        true
    });
    watch.step(0.2)?;
    let width = style.empty_columns.map(|empty| last_column + empty);
    let rows = last_row + style.empty_rows;
    out.write_all(style.charset.mark())?;
    let mut lost = Lost { count: 0, first: None };
    let mut line = String::new();
    let mut bytes = Vec::new();
    let mut next = 1;
    let mut failed = None;
    let mut end_row = |row: u32, line: &mut String, spans: &[(u32, usize, usize)]| -> Result<()> {
        if row < rows || style.ends_with_newline {
            line.push_str(style.newline.text());
        }
        if !style.charset.encode(line, &mut bytes) {
            lost.find(style.charset, row, line, spans);
        }
        line.clear();
        if bytes.len() > 1 << 16 {
            out.write_all(&bytes)?;
            bytes.clear();
        }
        if row.is_multiple_of(16_384) {
            watch.step(0.2 + 0.8 * row as f32 / rows as f32)?;
        }
        Ok(())
    };
    let mut texts: Vec<(u32, String)> = Vec::new();
    let mut spans = Vec::new();
    book.visit_rows(sheet, |row, cells| {
        if row > last_row {
            return false;
        }
        while next < row {
            compose(&mut line, &[], width.unwrap_or(0), style, &mut spans);
            if let Err(error) = end_row(next, &mut line, &spans) {
                failed = Some(error);
                return false;
            }
            next += 1;
        }
        texts.clear();
        texts.extend(cells.iter().filter_map(|used| {
            let value = match &used.result {
                Some(value) => Cow::Borrowed(value),
                None => Cow::Owned(book_value(&used.cell.content)),
            };
            let text = display(&value, used.cell.format.as_deref());
            (!text.is_empty()).then_some((used.column, text))
        }));
        // 列の数が揃っていない表では、最後の値で行を終える。
        let end = width.unwrap_or(texts.last().map_or(0, |(column, _)| *column));
        compose(&mut line, &texts, end, style, &mut spans);
        if let Err(error) = end_row(row, &mut line, &spans) {
            failed = Some(error);
            return false;
        }
        next = row + 1;
        true
    });
    if let Some(error) = failed {
        return Err(error);
    }
    while next <= rows {
        compose(&mut line, &[], width.unwrap_or(0), style, &mut spans);
        end_row(next, &mut line, &spans)?;
        next += 1;
    }
    out.write_all(&bytes)?;
    if let Some(first) = lost.first {
        return Err(Error::Unencodable {
            encoding: style.charset.name(),
            count: lost.count,
            first: first.to_string(),
        });
    }
    watch.step(1.)
}

/// 1行分の欄を並べる。`spans` には、列と、`line` の中での範囲を入れる。
fn compose(
    line: &mut String,
    texts: &[(u32, String)],
    end: u32,
    style: &CsvStyle,
    spans: &mut Vec<(u32, usize, usize)>,
) {
    spans.clear();
    let mut texts = texts.iter().peekable();
    for column in 1..=end {
        if column > 1 {
            line.push(style.separator);
        }
        match texts.next_if(|(at, _)| *at == column) {
            Some((_, text)) => {
                let start = line.len();
                field(line, text, style);
                spans.push((column, start, line.len()));
            }
            None if style.quote_empty => line.push_str("\"\""),
            None => {}
        }
    }
}

fn book_value(content: &Content) -> table_editor_core::Value {
    use table_editor_core::Value;
    match content {
        Content::Empty | Content::Formula(_) => Value::Empty,
        Content::Number(number) => Value::Number(*number),
        Content::Text(text) => Value::Text(text.clone()),
        Content::Bool(on) => Value::Bool(*on),
        Content::Error(kind) => Value::Error(*kind),
        Content::Kept(kept) => kept.value.clone(),
    }
}

fn field(line: &mut String, text: &str, style: &CsvStyle) {
    let special = |c: char| c == style.separator || matches!(c, '"' | '\n' | '\r');
    if style.quote_all || text.contains(special) {
        line.push('"');
        line.push_str(&text.replace('"', "\"\""));
        line.push('"');
    } else {
        line.push_str(text);
    }
}

struct Lost {
    count: usize,
    first: Option<Pos>,
}

impl Lost {
    fn find(&mut self, charset: Charset, row: u32, line: &str, spans: &[(u32, usize, usize)]) {
        for (column, start, end) in spans {
            if !charset.encode(&line[*start..*end], &mut Vec::new()) {
                self.count += 1;
                self.first.get_or_insert(Pos::new(row, *column));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use table_editor_core::{Axis, Value};

    fn open(bytes: &[u8]) -> Loaded {
        read(bytes, "S", ',', CsvChoice::default(), &Watch::default()).unwrap()
    }

    fn saved(loaded: &Loaded) -> Vec<u8> {
        let mut out = Vec::new();
        write(&loaded.book, 0, &loaded.style, &mut out, &Watch::default()).unwrap();
        out
    }

    #[test]
    fn unedited_files_come_back_byte_for_byte() {
        for text in [
            "",
            "a",
            "a,b\n1,2\n",
            "a,b\r\n1,2",
            "a\rb\r",
            "番号,日付\r\n007,1-2\r\nMARCH1,2026/12/28\r\n1234567890123456,1e5\r\n",
            "a,,\n,,\n,b,\n",
            "a,b,c\n1\n\n1,2\n\n",
            "\n\na\n\n",
            ",,\n",
            "\"a\",\"b\"\n\"1\",\"\"\n",
            "\"a\",\"b\"\n\"1\",\n",
            "\"a,b\",\"c\"\"d\"\n\"1\n2\",3\n",
            "=A1+1,'x, 5 ,+3,1.50,\"1,234\",50%,TRUE,true\n",
            "a;b;c\n1,5;2;3\n",
            "a\tb\n1\t2\n",
        ] {
            let loaded = open(text.as_bytes());
            assert!(loaded.notes.is_empty(), "{text:?} {:?}", loaded.notes);
            assert_eq!(String::from_utf8(saved(&loaded)).unwrap(), text);
        }
    }

    #[test]
    fn every_encoding_is_found_and_kept() {
        let text = "氏名,住所\r\n山田 太郎,東京都千代田区\r\n髙橋,①②～−\r\n";
        for charset in Charset::CHOICES {
            let text =
                if charset == Charset::EUC_JP { text.replace('髙', "高") } else { text.into() };
            let mut bytes = charset.mark().to_vec();
            assert!(charset.encode(&text.replace('−', "－"), &mut bytes));
            let loaded = open(&bytes);
            assert_eq!(loaded.style.charset, charset);
            assert_eq!(loaded.book.value(0, Pos::new(2, 1)), Value::Text("山田 太郎".into()));
            assert_eq!(saved(&loaded), bytes, "{}", charset.name());
        }
        let mut bytes = Vec::new();
        Charset::UTF16LE.encode(text, &mut bytes);
        let loaded = open(&bytes);
        assert_eq!(loaded.style.charset, Charset { bom: false, ..Charset::UTF16LE });
        assert_eq!(saved(&loaded), bytes);
    }

    #[test]
    fn a_wrong_encoding_can_be_chosen_again() {
        let mut bytes = Vec::new();
        Charset::SHIFT_JIS.encode("表,ソ\n", &mut bytes);
        let choice = |charset| CsvChoice { charset: Some(charset), separator: None };
        let read = |charset| read(&bytes, "S", ',', choice(charset), &Watch::default()).unwrap();
        assert!(!read(Charset::UTF8).notes.is_empty());
        let right = read(Charset::SHIFT_JIS);
        assert_eq!(right.book.value(0, Pos::new(1, 2)), Value::Text("ソ".into()));
        assert!(right.notes.is_empty());
    }

    #[test]
    fn characters_that_cannot_be_written_are_reported() {
        let mut bytes = Vec::new();
        Charset::SHIFT_JIS.encode("名前,メモ\r\n山田,あ\r\n", &mut bytes);
        let mut loaded = open(&bytes);
        loaded.book.type_text(0, Pos::new(3, 2), "😀").unwrap();
        loaded.book.type_text(0, Pos::new(4, 1), "한").unwrap();
        let result = write(&loaded.book, 0, &loaded.style, &mut Vec::new(), &Watch::default());
        let Err(Error::Unencodable { count, first, .. }) = result else { panic!("{result:?}") };
        assert_eq!((count, first.as_str()), (2, "B3"));
    }

    #[test]
    fn edits_and_formulas_are_written_as_shown() {
        let mut loaded = open(b"a,b,\n1,2,\n");
        let book = &mut loaded.book;
        book.type_text(0, Pos::new(3, 1), "=A2+0.5").unwrap();
        book.set_column_kind(0, 2, table_editor_core::ColumnKind::Date).unwrap();
        book.type_text(0, Pos::new(3, 2), "2026/1/5").unwrap();
        book.insert(0, Axis::Rows, 2, 1).unwrap();
        assert_eq!(String::from_utf8(saved(&loaded)).unwrap(), "a,b,\n,,\n1,2,\n1.5,2026/01/05,\n");
        loaded.book.delete(0, Axis::Columns, 1, 1).unwrap();
        assert_eq!(String::from_utf8(saved(&loaded)).unwrap(), "b,\n,\n2,\n2026/01/05,\n");
    }

    #[test]
    fn problems_are_noted() {
        assert_eq!(open(b"a,\"b\nc").notes.len(), 1);
        assert_eq!(open(b"a\r\nb\nc\n").notes.len(), 1);
        let watch = Watch::default();
        watch.cancel();
        let result = read(b"a", "S", ',', CsvChoice::default(), &watch);
        assert!(matches!(result, Err(Error::Cancelled)));
    }
}
