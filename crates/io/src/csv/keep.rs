//! 開いたファイルのバイト列を持ち、変えていない行と欄を、そのまま書き戻す（N3）。
//!
//! 今の表と元の行を、中身で突き合わせる。操作の履歴に頼らないので、
//! 「元に戻す」や並べ替えの後でも、同じ中身の行は元の書き方のまま残る。

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::ops::Range;
use std::sync::Arc;

use encoding_rs::{Encoding, ISO_2022_JP, REPLACEMENT, UTF_16BE, UTF_16LE};
use rust_crisp_sheet_core::format::display;
use rust_crisp_sheet_core::layout::{Layout, Structure};
use rust_crisp_sheet_core::{Axis, Book, Content, Pos};

use super::{CsvStyle, Fields, Lost, book_value};
use crate::error::{Error, Result, Watch};

/// 数の違う行の並びを、似ているものどうしで組にするときの、組み合わせの上限。
const PAIR_LIMIT: usize = 4_096;

/// 最後に開いた（または保存した）ファイル。
#[derive(Clone)]
pub(crate) struct Source {
    bytes: Arc<Vec<u8>>,
    /// 先頭の BOM の長さ。
    mark: usize,
    style: CsvStyle,
    /// 書いてあるシートの、開いた（または保存した）ときの番号。
    sheet: usize,
}

/// 欄1つの、バイト列の中での範囲。区切りと改行は含まない。
struct RawField {
    range: Range<usize>,
    quoted: bool,
}

struct RawFields<'a> {
    bytes: &'a [u8],
    at: usize,
    /// 1文字の単位が2バイトなら、上の桁が先か。
    wide: Option<bool>,
    separator: u16,
    row_end: bool,
    /// 「"」が閉じないまま終わったか。
    unclosed: bool,
}

impl RawFields<'_> {
    fn unit(&self, at: usize) -> Option<u16> {
        match self.wide {
            None => self.bytes.get(at).map(|byte| u16::from(*byte)),
            Some(big) => {
                let pair = [*self.bytes.get(at)?, *self.bytes.get(at + 1)?];
                Some(if big { u16::from_be_bytes(pair) } else { u16::from_le_bytes(pair) })
            }
        }
    }

    /// 次の欄。区切り方は `Fields` と同じ。
    fn next(&mut self) -> Option<RawField> {
        const QUOTE: u16 = b'"' as u16;
        const LF: u16 = b'\n' as u16;
        const CR: u16 = b'\r' as u16;
        if self.row_end && self.at >= self.bytes.len() {
            return None;
        }
        let step = if self.wide.is_some() { 2 } else { 1 };
        let start = self.at;
        let mut at = start;
        let quoted = self.unit(at) == Some(QUOTE);
        if quoted {
            at += step;
            loop {
                match self.unit(at) {
                    None => {
                        self.unclosed = true;
                        break;
                    }
                    Some(QUOTE) if self.unit(at + step) == Some(QUOTE) => at += 2 * step,
                    Some(QUOTE) => {
                        at += step;
                        break;
                    }
                    Some(_) => at += step,
                }
            }
        }
        let next = loop {
            match self.unit(at) {
                None => {
                    // 2バイトに満たない残りも、欄に含める。
                    at = self.bytes.len();
                    self.row_end = true;
                    break at;
                }
                Some(unit) if unit == self.separator => {
                    self.row_end = false;
                    break at + step;
                }
                Some(CR) if self.unit(at + step) == Some(LF) => {
                    self.row_end = true;
                    break at + 2 * step;
                }
                Some(CR | LF) => {
                    self.row_end = true;
                    break at + step;
                }
                Some(_) => at += step,
            }
        };
        self.at = next;
        Some(RawField { range: start..at, quoted })
    }
}

/// 行の中身の印。中身を比べる代わりに使うので、衝突しない長さにする。
#[derive(Clone)]
struct Marks {
    keys: [RandomState; 2],
    buffer: Vec<u8>,
}

impl Marks {
    fn new() -> Self {
        Self { keys: [RandomState::new(), RandomState::new()], buffer: Vec::new() }
    }

    fn add(&mut self, column: u32, text: &str) {
        if !text.is_empty() {
            self.buffer.extend(column.to_le_bytes());
            self.buffer.extend((text.len() as u64).to_le_bytes());
            self.buffer.extend(text.as_bytes());
        }
    }

    /// 加えた欄の印。何もなければ 0。
    fn take(&mut self) -> u128 {
        if self.buffer.is_empty() {
            return 0;
        }
        let [high, low] = [0, 1].map(|i| u128::from(self.keys[i].hash_one(&self.buffer)));
        self.buffer.clear();
        high << 64 | low | 1
    }
}

/// 保存するときに要る、元の行の番号。0 から数える。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum From {
    /// 中身が同じ行。
    Same(usize),
    /// 一部を変えた行。
    Edited(usize),
    New,
}

struct Plan {
    /// 今の行ごとの、元の行。
    rows: Vec<From>,
    /// 元の行の始まりと、最後の行の終わり。
    starts: Vec<usize>,
    /// 今の列（1 から）から、元の列へ。列が動いていなければ `None`。
    columns: Option<Columns>,
    last_column: u32,
    /// 元の最後の欄は、「"」が閉じていない。
    unclosed: bool,
}

/// 列の挿入と削除による、列の番号の対応。
struct Columns {
    layout: Layout,
    sheet: usize,
}

impl Columns {
    /// 元の列の、今の番号。
    fn now(&self, old: u32) -> Option<u32> {
        self.layout.span(self.sheet, Axis::Columns, [old, old]).map(|[now, _]| now)
    }
}

impl Source {
    /// バイト単位で区切りを見つけられない文字コードなら `None`。
    pub fn new(bytes: Arc<Vec<u8>>, style: &CsvStyle, sheet: usize) -> Option<Self> {
        let encoding = style.charset.encoding;
        if encoding == ISO_2022_JP || encoding == REPLACEMENT {
            return None;
        }
        let mark = match Encoding::for_bom(&bytes) {
            Some((found, length)) if found == encoding => length,
            _ => 0,
        };
        Some(Self { bytes, mark, style: style.clone(), sheet })
    }

    /// 元のファイルの書き方。
    pub fn style(&self) -> &CsvStyle {
        &self.style
    }

    /// この書き方で保存するとき、元のバイト列を使えるか。
    pub fn fits(&self, book: &Book, sheet: usize, style: &CsvStyle) -> bool {
        self.style.charset == style.charset
            && self.style.separator == style.separator
            && self.style.newline == style.newline
            && self.style.quote_all == style.quote_all
            && self.layout(book).now(self.sheet) == Some(sheet)
    }

    /// 開いて（または保存して）からの、行・列・シートの動き。
    fn layout(&self, book: &Book) -> Layout {
        let changes = book.structures();
        let mut sheets = book.sheet_names().count();
        for change in &changes {
            match change {
                Structure::AddSheet { .. } => sheets -= 1,
                Structure::DeleteSheet { .. } => sheets += 1,
                _ => {}
            }
        }
        let mut layout = Layout::new((0..sheets).map(|index| index.to_string()));
        changes.iter().for_each(|change| layout.apply(change));
        layout
    }

    fn fields(&self, range: Range<usize>) -> RawFields<'_> {
        let encoding = self.style.charset.encoding;
        RawFields {
            bytes: &self.bytes[..range.end],
            at: range.start,
            wide: (encoding == UTF_16LE || encoding == UTF_16BE).then_some(encoding == UTF_16BE),
            separator: self.style.separator as u16,
            row_end: true,
            unclosed: false,
        }
    }

    /// 欄を読んだ文字。
    fn text(&self, field: &RawField) -> Cow<'_, str> {
        let bytes = &self.bytes[field.range.clone()];
        let (text, _) = self.style.charset.encoding.decode_without_bom_handling(bytes);
        if !field.quoted {
            return text;
        }
        let read = Fields::new(&text, self.style.separator).next().unwrap_or_default();
        Cow::Owned(read.into_owned())
    }

    fn plan(&self, book: &Book, sheet: usize, style: &CsvStyle, watch: &Watch) -> Result<Plan> {
        let layout = self.layout(book);
        let moved = book.structures().iter().any(|change| {
            matches!(
                change,
                Structure::Insert { axis: Axis::Columns, .. }
                    | Structure::Delete { axis: Axis::Columns, .. }
            )
        });
        let columns = moved.then_some(Columns { layout, sheet: self.sheet });
        // 元の行と今の行を、並行して読む。印を比べるので、鍵は同じものを使う。
        let marks = Marks::new();
        let read_old = || -> Result<(Vec<usize>, Vec<u128>, bool)> {
            let mut marks = marks.clone();
            let mut fields = self.fields(self.mark..self.bytes.len());
            let (mut starts, mut old) = (vec![self.mark], Vec::new());
            let mut column = 0;
            // 列の対応は行ごとに変わらないので、覚えておく。
            let mut known: Vec<Option<u32>> = Vec::new();
            while let Some(field) = fields.next() {
                column += 1;
                let now = match &columns {
                    None => Some(column),
                    Some(columns) => {
                        if known.len() < column as usize {
                            known.push(columns.now(column));
                        }
                        known[column as usize - 1]
                    }
                };
                if let Some(now) = now {
                    marks.add(now, &self.text(&field));
                }
                if fields.row_end {
                    old.push(marks.take());
                    starts.push(fields.at);
                    column = 0;
                    if old.len().is_multiple_of(65_536) {
                        // 進み具合は今の行のほうで示す。ここでは中止だけを見る。
                        watch.step(watch.progress())?;
                    }
                }
            }
            Ok((starts, old, fields.unclosed))
        };
        let read_new = || -> Result<(Vec<u128>, u32)> {
            let mut new: Vec<u128> = Vec::new();
            let mut marks = marks.clone();
            let mut last_column = 0;
            let mut stopped = None;
            let total = book.size(sheet).0.max(1) as f32;
            book.visit_rows(sheet, |row, cells| {
                for (column, text) in shown(cells) {
                    last_column = last_column.max(column);
                    marks.add(column, &text);
                }
                let mark = marks.take();
                if mark != 0 {
                    new.resize(row as usize - 1, 0);
                    new.push(mark);
                }
                if row.is_multiple_of(16_384)
                    && let Err(error) = watch.step(0.6 * (row as f32 / total).min(1.))
                {
                    stopped = Some(error);
                    return false;
                }
                true
            });
            if let Some(error) = stopped {
                return Err(error);
            }
            Ok((new, last_column))
        };
        let (old, new) = std::thread::scope(|scope| {
            let old = scope.spawn(read_old);
            let new = read_new();
            (old.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)), new)
        });
        let ((starts, old, unclosed), (mut new, last_column)) = (old?, new?);
        new.resize(new.len() + style.empty_rows as usize, 0);

        let mut rows = align(&old, &new);
        self.pair_edited(book, sheet, &old, &starts, &mut rows, last_column, columns.as_ref());
        Ok(Plan { rows, starts, columns, last_column, unclosed })
    }

    /// 中身の違う行を、前後の同じ行の間で、元の行と組にする。
    #[allow(clippy::too_many_arguments)]
    fn pair_edited(
        &self,
        book: &Book,
        sheet: usize,
        old: &[u128],
        starts: &[usize],
        rows: &mut [From],
        last_column: u32,
        columns: Option<&Columns>,
    ) {
        let mut used = vec![false; old.len()];
        for from in rows.iter() {
            if let From::Same(row) = from {
                used[*row] = true;
            }
        }
        let same = |from: &From| if let From::Same(row) = from { Some(*row) } else { None };
        let (mut at, mut before) = (0, 0);
        while at < rows.len() {
            if let Some(row) = same(&rows[at]) {
                before = row + 1;
                at += 1;
                continue;
            }
            let end = rows[at..].iter().position(|from| same(from).is_some());
            let end = end.map_or(rows.len(), |end| at + end);
            let after = rows.get(end).and_then(same).unwrap_or(old.len());
            // 並べ替えた後は、後ろの行が前にあることもある。
            let limit = if after >= before { after } else { old.len() };
            let free: Vec<usize> =
                (before..limit).filter(|row| !used[*row]).take(end - at + PAIR_LIMIT).collect();
            let count = end - at;
            let pairs: Vec<(usize, usize)> = if count != free.len()
                && count * free.len() <= PAIR_LIMIT
            {
                let new: Vec<Vec<(u32, String)>> = (at..end)
                    .map(|row| {
                        (1..=last_column)
                            .map(|column| {
                                let at = Pos::new(row as u32 + 1, column);
                                let format = book.cell(sheet, at).format;
                                (column, display(&book.value(sheet, at), format.as_deref()))
                            })
                            .filter(|(_, text)| !text.is_empty())
                            .collect()
                    })
                    .collect();
                let old: Vec<Vec<(u32, String)>> = free
                    .iter()
                    .map(|row| {
                        let mut fields = self.fields(starts[*row]..starts[row + 1]);
                        let mut found = Vec::new();
                        let mut column = 0;
                        while let Some(field) = fields.next() {
                            column += 1;
                            let now = columns.map_or(Some(column), |columns| columns.now(column));
                            if let Some(now) = now {
                                found.push((now, self.text(&field).into_owned()));
                            }
                            if fields.row_end {
                                break;
                            }
                        }
                        found
                    })
                    .collect();
                closest(&new, &old)
            } else {
                (0..count.min(free.len())).map(|i| (i, i)).collect()
            };
            for (new, old) in pairs {
                rows[at + new] = From::Edited(free[old]);
                used[free[old]] = true;
            }
            at = end;
        }
    }

    /// 元のファイルから変わる行の数。足した行と消した行も数える。
    pub fn changed_rows(&self, book: &Book, sheet: usize, style: &CsvStyle) -> Option<usize> {
        let plan = self.plan(book, sheet, style, &Watch::default()).ok()?;
        let old = plan.starts.len() - 1;
        if plan.columns.is_some() {
            return Some(old.max(plan.rows.len()));
        }
        let (mut kept, mut edited, mut next) = (0, 0, 0);
        for from in &plan.rows {
            match from {
                // 並べ替えで前後した行は、変わる行に数える。
                From::Same(row) if *row >= next => {
                    kept += 1;
                    next = row + 1;
                }
                From::Same(_) | From::Edited(_) => edited += 1,
                From::New => {}
            }
        }
        let added = plan.rows.len() - kept - edited;
        Some(edited + added + (old - kept - edited))
    }

    /// 今の表を書く。
    pub fn write(
        &self,
        book: &Book,
        sheet: usize,
        style: &CsvStyle,
        out: &mut impl Write,
        watch: &Watch,
    ) -> Result<()> {
        let plan = self.plan(book, sheet, style, watch)?;
        out.write_all(&self.bytes[..self.mark])?;
        let mut row = Row {
            source: self,
            plan: &plan,
            style,
            // 欄の数が揃っているファイルでは、足した行も揃える。
            width: style.empty_columns.map(|empty| plan.last_column + empty),
            bytes: Vec::new(),
            start: 0,
            after_cr: false,
            breaks: ["\r", "\n"].map(|text| {
                let mut bytes = Vec::new();
                style.charset.encode(text, &mut bytes);
                bytes
            }),
            lost: Lost { count: 0, first: None },
        };
        let mut next = 0;
        let mut failed = None;
        let total = plan.rows.len();
        let mut end_row = |row: &mut Row<'_>, index: usize| -> Result<()> {
            if row.bytes.len() > 1 << 16 {
                out.write_all(&row.bytes)?;
                row.bytes.clear();
            }
            if index.is_multiple_of(16_384) {
                watch.step(0.6 + 0.4 * index as f32 / total as f32)?;
            }
            Ok(())
        };
        book.visit_rows(sheet, |number, cells| {
            let index = number as usize - 1;
            if index >= total {
                return false;
            }
            while next <= index {
                // 閉じていない「"」のある行は、書き直すことがある。
                let same = matches!(plan.rows[next], From::Same(_))
                    && plan.columns.is_none()
                    && !plan.unclosed;
                let texts =
                    if next == index && !same { shown(cells).collect() } else { Vec::new() };
                row.push(next, &texts);
                if let Err(error) = end_row(&mut row, next) {
                    failed = Some(error);
                    return false;
                }
                next += 1;
            }
            true
        });
        if let Some(error) = failed {
            return Err(error);
        }
        while next < total {
            row.push(next, &[]);
            end_row(&mut row, next)?;
            next += 1;
        }
        let Row { bytes, lost, .. } = row;
        out.write_all(&bytes)?;
        lost.check(style.charset)?;
        watch.step(1.)
    }
}

/// 書いている途中の行。
struct Row<'a> {
    source: &'a Source,
    plan: &'a Plan,
    style: &'a CsvStyle,
    width: Option<u32>,
    bytes: Vec<u8>,
    /// `bytes` の中の、書いている行の始まり。
    start: usize,
    /// 前の行を CR だけで終えたか。
    after_cr: bool,
    /// CR と LF のバイト列。
    breaks: [Vec<u8>; 2],
    lost: Lost,
}

impl Row<'_> {
    fn push(&mut self, index: usize, texts: &[(u32, String)]) {
        let last = index + 1 == self.plan.rows.len();
        self.start = self.bytes.len();
        let (row, same) = match self.plan.rows[index] {
            From::Same(row) => (Some(row), true),
            From::Edited(row) => (Some(row), false),
            From::New => (None, false),
        };
        let source = self.source;
        let mut ending = 0..0;
        // 閉じていない「"」は、ファイルの最後でだけ、そのまま使える。
        let open_end = self.plan.unclosed && row == Some(self.plan.starts.len() - 2);
        let mut old = Vec::new();
        if let Some(row) = row {
            let range = self.plan.starts[row]..self.plan.starts[row + 1];
            let mut fields = source.fields(range.clone());
            while let Some(field) = fields.next() {
                old.push(field);
                if fields.row_end {
                    break;
                }
            }
            let end = old.last().map_or(range.start, |field| field.range.end);
            ending = end..range.end;
            let at_end = last && row + 2 == self.plan.starts.len();
            if same && self.plan.columns.is_none() && (at_end || !open_end) {
                self.bytes.extend_from_slice(&source.bytes[range.start..end]);
                if at_end {
                    return self.end_with(|bytes| bytes.extend_from_slice(&source.bytes[ending]));
                }
                return self.finish(last, ending);
            }
        }

        // 今の列ごとの、元の欄。
        let mut before: Vec<(u32, &RawField)> = Vec::with_capacity(old.len());
        for (column, field) in (1..).zip(&old) {
            let now = match &self.plan.columns {
                Some(columns) => columns.now(column),
                None => Some(column),
            };
            before.extend(now.map(|now| (now, field)));
        }
        let filled = texts.last().map_or(0, |(column, _)| *column);
        let end = match row {
            Some(_) => before.last().map_or(0, |(column, _)| *column).max(filled),
            None => self.width.unwrap_or(filled),
        };
        let mut texts = texts.iter().peekable();
        let mut before = before.into_iter().peekable();
        for column in 1..=end {
            if column > 1 {
                self.encode(index, column, &self.style.separator.to_string());
            }
            let text = texts.next_if(|(at, _)| *at == column).map_or("", |(_, text)| text);
            let field = before.next_if(|(at, _)| *at == column).map(|(_, field)| field);
            let reusable = |field: &&RawField| {
                !(open_end && old.last().is_some_and(|last| last.range == field.range))
            };
            if let Some(field) = field.filter(reusable)
                && source.text(field) == text
            {
                self.bytes.extend_from_slice(&source.bytes[field.range.clone()]);
                continue;
            }
            let special = |c: char| c == self.style.separator || matches!(c, '"' | '\n' | '\r');
            let quoted = match field {
                Some(field) => field.quoted,
                None if text.is_empty() => self.style.quote_empty,
                None => self.style.quote_all,
            };
            if quoted || text.contains(special) {
                self.encode(index, column, &format!("\"{}\"", text.replace('"', "\"\"")));
            } else {
                self.encode(index, column, text);
            }
        }
        self.finish(last, ending);
    }

    /// 行を終える。元の改行があれば、それを使う。
    fn finish(&mut self, last: bool, ending: Range<usize>) {
        if last && !self.style.ends_with_newline {
            return;
        }
        let (source, style) = (self.source, self.style);
        self.end_with(|bytes| {
            if ending.is_empty() {
                style.charset.encode(style.newline.text(), bytes);
            } else {
                bytes.extend_from_slice(&source.bytes[ending]);
            }
        });
    }

    /// 改行を書く。CR で終わる行の後の空の行を LF で終えると、2つで1つの改行に
    /// 読まれて行が減るので、CRLF にする。
    fn end_with(&mut self, write: impl FnOnce(&mut Vec<u8>)) {
        let from = self.bytes.len();
        write(&mut self.bytes);
        let [cr, lf] = &self.breaks;
        if self.after_cr && from == self.start && self.bytes[from..] == lf[..] {
            self.bytes.truncate(from);
            self.bytes.extend_from_slice(cr);
            self.bytes.extend_from_slice(lf);
        }
        self.after_cr = self.bytes[from..] == cr[..];
    }

    fn encode(&mut self, index: usize, column: u32, text: &str) {
        if !self.style.charset.encode(text, &mut self.bytes) {
            self.lost.count += 1;
            self.lost.first.get_or_insert(Pos::new(index as u32 + 1, column));
        }
    }
}

impl Lost {
    pub(super) fn check(&self, charset: crate::text::Charset) -> Result<()> {
        match self.first {
            None => Ok(()),
            Some(first) => Err(Error::Unencodable {
                encoding: charset.name(),
                count: self.count,
                first: first.to_string(),
            }),
        }
    }
}

/// 行の、空でないセルの列と、書き出す文字。
pub(super) fn shown(
    cells: &[rust_crisp_sheet_core::Used],
) -> impl Iterator<Item = (u32, String)> + '_ {
    cells.iter().filter_map(|used| {
        if used.result.is_none() && used.cell.content == Content::Empty {
            return None;
        }
        let value = match &used.result {
            Some(value) => Cow::Borrowed(value),
            None => Cow::Owned(book_value(&used.cell.content)),
        };
        let text = display(&value, used.cell.format.as_deref());
        (!text.is_empty()).then_some((used.column, text))
    })
}

/// 同じ中身の行を合わせる。前後の同じ所を先に決め、間は、早い順に1回ずつ使う。
fn align(old: &[u128], new: &[u128]) -> Vec<From> {
    let mut rows = vec![From::New; new.len()];
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev());
    let tail = tail.take_while(|(a, b)| a == b).count();
    (0..head).for_each(|row| rows[row] = From::Same(row));
    (1..=tail).for_each(|back| rows[new.len() - back] = From::Same(old.len() - back));

    let mut places: HashMap<u128, Vec<usize>> = HashMap::new();
    for row in (head..old.len() - tail).rev() {
        places.entry(old[row]).or_default().push(row);
    }
    let end = new.len() - tail;
    for (mark, from) in new[head..end].iter().zip(&mut rows[head..end]) {
        if let Some(row) = places.get_mut(mark).and_then(Vec::pop) {
            *from = From::Same(row);
        }
    }
    rows
}

/// 順番を変えずに、同じ欄がいちばん多くなる組を選ぶ。
fn closest(new: &[Vec<(u32, String)>], old: &[Vec<(u32, String)>]) -> Vec<(usize, usize)> {
    let score = |a: &[(u32, String)], b: &[(u32, String)]| {
        let mut b = b.iter().peekable();
        let mut same = 0;
        for cell in a {
            while b.next_if(|other| other.0 < cell.0).is_some() {}
            same += usize::from(b.peek() == Some(&cell));
        }
        1 + 2 * same
    };
    let wide = old.len() + 1;
    // best[i * wide + j] は、new[i..] と old[j..] の点。
    let mut best = vec![0; (new.len() + 1) * wide];
    for i in (0..new.len()).rev() {
        for j in (0..old.len()).rev() {
            let both = score(&new[i], &old[j]) + best[(i + 1) * wide + j + 1];
            best[i * wide + j] = both.max(best[(i + 1) * wide + j]).max(best[i * wide + j + 1]);
        }
    }
    let (mut i, mut j, mut pairs) = (0, 0, Vec::new());
    while i < new.len() && j < old.len() {
        let now = best[i * wide + j];
        if now == best[(i + 1) * wide + j] {
            i += 1;
        } else if now == best[i * wide + j + 1] {
            j += 1;
        } else {
            pairs.push((i, j));
            i += 1;
            j += 1;
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::super::{CsvChoice, Loaded, Newline, read};
    use super::*;
    use crate::text::Charset;
    use rust_crisp_sheet_core::Value;

    struct Opened {
        loaded: Loaded,
        source: Source,
    }

    fn open(bytes: &[u8]) -> Opened {
        let loaded = read(bytes, "S", ',', CsvChoice::default(), &Watch::default()).unwrap();
        let source = Source::new(Arc::new(bytes.to_vec()), &loaded.style, 0).unwrap();
        Opened { loaded, source }
    }

    impl Opened {
        fn bytes(&self) -> Vec<u8> {
            let (book, style) = (&self.loaded.book, &self.loaded.style);
            assert!(self.source.fits(book, 0, style));
            let mut out = Vec::new();
            self.source.write(book, 0, style, &mut out, &Watch::default()).unwrap();
            out
        }

        fn saved(&self) -> String {
            String::from_utf8(self.bytes()).unwrap()
        }

        fn typed(&mut self, at: &str, text: &str) -> &mut Self {
            self.loaded
                .book
                .type_text(0, rust_crisp_sheet_core::Area::parse(at).unwrap().first, text)
                .unwrap();
            self
        }

        fn changed(&self) -> usize {
            self.source.changed_rows(&self.loaded.book, 0, &self.loaded.style).unwrap()
        }
    }

    const MIXED: &str = "番号,\"名前\", メモ ,日付\r\n007,\"山田\",\" a \",1-2\n\
        1234567890123456789,鈴木,\"x\"\"y\",3/4\r\n\r\n\"010\",\"佐藤, 太郎\"\r5,,\"\",\n,,\n\"最後\",1.50";

    #[test]
    fn only_the_edited_field_changes() {
        for (at, text, before, after) in [
            ("A2", "008", "007,", "008,"),
            ("B2", "田中", "\"山田\"", "\"田中\""),
            ("B3", "a,b", "鈴木", "\"a,b\""),
            ("D3", "5/6", "3/4", "5/6"),
            ("C6", "q", "5,,\"\",", "5,,\"q\","),
            ("B8", "2.75", "1.50", "2.75"),
            ("A8", "", "\"最後\"", "\"\""),
        ] {
            let mut file = open(MIXED.as_bytes());
            assert_eq!(file.saved(), MIXED);
            assert_eq!(file.changed(), 0);
            file.loaded
                .book
                .set_column_kind(0, 4, rust_crisp_sheet_core::ColumnKind::Text)
                .unwrap();
            file.typed(at, text);
            let shown =
                file.loaded.book.value(0, rust_crisp_sheet_core::Area::parse(at).unwrap().first);
            assert_eq!(file.saved(), MIXED.replacen(before, after, 1), "{at} {shown:?}");
            assert_eq!(file.changed(), 1, "{at}");
            file.loaded.book.undo().unwrap();
            assert_eq!(file.saved(), MIXED, "{at}");
        }
    }

    #[test]
    fn rows_can_be_added_removed_and_sorted() {
        let text = "\"a\", 1\r\n\"b\",2\nc,\"3\"\r\nd,4";
        let mut file = open(text.as_bytes());
        file.loaded.book.insert(0, Axis::Rows, 2, 1).unwrap();
        file.typed("A2", "new").typed("B3", "9");
        assert_eq!(file.saved(), "\"a\", 1\r\nnew,\r\n\"b\",9\nc,\"3\"\r\nd,4");
        assert_eq!(file.changed(), 2);

        let mut file = open(text.as_bytes());
        file.loaded.book.delete(0, Axis::Rows, 2, 1).unwrap();
        assert_eq!(file.saved(), "\"a\", 1\r\nc,\"3\"\r\nd,4");
        assert_eq!(file.changed(), 1);

        let mut file = open(text.as_bytes());
        file.typed("A5", "e");
        assert_eq!(file.saved(), "\"a\", 1\r\n\"b\",2\nc,\"3\"\r\nd,4\r\ne,");

        let mut file = open(text.as_bytes());
        let area = rust_crisp_sheet_core::Area { first: Pos::new(1, 1), last: Pos::new(4, 2) };
        let key = rust_crisp_sheet_core::sort::Key {
            column: 1,
            order: rust_crisp_sheet_core::sort::Order::Descending,
        };
        let options =
            rust_crisp_sheet_core::sort::Options { has_header: false, case_sensitive: false };
        file.loaded.book.sort(0, area, &[key], options).unwrap();
        assert_eq!(file.saved(), "d,4\r\nc,\"3\"\r\n\"b\",2\n\"a\", 1");
    }

    #[test]
    fn columns_can_be_added_and_removed() {
        let text = "\"a\",b,\"c\"\n,,\n1,\"2\",3\r\n";
        let mut file = open(text.as_bytes());
        file.loaded.book.insert(0, Axis::Columns, 2, 1).unwrap();
        file.typed("B1", "x");
        assert_eq!(file.saved(), "\"a\",x,b,\"c\"\n,,,\n1,,\"2\",3\r\n");
        assert_eq!(file.changed(), 3);
        file.loaded.book.undo().unwrap();
        file.loaded.book.undo().unwrap();
        assert_eq!(file.saved(), text);
        file.loaded.book.delete(0, Axis::Columns, 1, 1).unwrap();
        assert_eq!(file.saved(), "b,\"c\"\n,\n\"2\",3\r\n");
        // 1行目を消していても、列の対応は変わらない。
        file.loaded.book.delete(0, Axis::Rows, 1, 1).unwrap();
        assert_eq!(file.saved(), ",\n\"2\",3\r\n");
    }

    #[test]
    fn every_encoding_keeps_its_other_bytes() {
        let text = "\"氏名\", 表 \r\n山田,\"ソ\"\nx,y\r";
        for charset in Charset::CHOICES {
            let mut bytes = charset.mark().to_vec();
            assert!(charset.encode(text, &mut bytes));
            let mut file = open(&bytes);
            assert_eq!(file.bytes(), bytes, "{}", charset.name());
            file.typed("B2", "能");
            let mut wanted = charset.mark().to_vec();
            charset.encode(&text.replace('ソ', "能"), &mut wanted);
            assert_eq!(file.bytes(), wanted, "{}", charset.name());
        }
    }

    #[test]
    fn unreadable_bytes_and_open_quotes_survive() {
        let mut file = open(b"a\xff,\"b\"\nc,1\n");
        file.typed("B2", "2");
        assert_eq!(file.bytes(), b"a\xff,\"b\"\nc,2\n");
        let text = "a,1\nb,\"c\nd\n";
        let mut file = open(text.as_bytes());
        assert_eq!(file.saved(), text);
        file.typed("B1", "2");
        assert_eq!(file.saved(), "a,2\nb,\"c\nd\n");
        // 後ろに行を足すときは、「"」を閉じる。
        file.typed("A3", "e");
        let again = open(&file.bytes());
        assert_eq!(again.loaded.book.value(0, Pos::new(3, 1)), Value::Text("e".into()));
        assert_eq!(again.loaded.book.value(0, Pos::new(2, 2)), Value::Text("c\nd\n".into()));
    }

    #[test]
    fn unwritable_characters_are_reported_only_where_edited() {
        let mut bytes = Vec::new();
        Charset::SHIFT_JIS.encode("名前,メモ\r\n山田,あ\r\n", &mut bytes);
        let mut file = open(&bytes);
        file.typed("B2", "😀");
        let style = &file.loaded.style;
        let result =
            file.source.write(&file.loaded.book, 0, style, &mut Vec::new(), &Watch::default());
        let Err(Error::Unencodable { count, first, .. }) = result else { panic!("{result:?}") };
        assert_eq!((count, first.as_str()), (1, "B2"));
    }

    #[test]
    fn a_new_style_does_not_reuse_the_old_bytes() {
        let file = open(b"a,b\n");
        let book = &file.loaded.book;
        let style = file.loaded.style.clone();
        assert!(!file.source.fits(book, 0, &CsvStyle { newline: Newline::Cr, ..style.clone() }));
        assert!(!file.source.fits(book, 0, &CsvStyle { separator: '\t', ..style.clone() }));
        assert!(!file.source.fits(book, 0, &CsvStyle { charset: Charset::SHIFT_JIS, ..style }));
    }

    #[test]
    fn random_edits_always_read_back_the_same() {
        let mut seed = 7u64;
        let mut random = move |limit: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963);
            (seed >> 33) % limit
        };
        let pieces = ["", "a", "\"a\"", " b ", "007", "\"x,y\"", "\"\"", "1-2", "\"p\nq\"", "3.50"];
        for round in 0..150 {
            let mut text = String::new();
            for _ in 0..random(7) + 1 {
                for column in 0..random(4) + 1 {
                    if column > 0 {
                        text.push(',');
                    }
                    text += pieces[random(10) as usize];
                }
                text += ["\r\n", "\n", "\r"][random(3) as usize];
            }
            if random(3) == 0 {
                text += "z";
            }
            let mut file = open(text.as_bytes());
            assert_eq!(file.saved(), text, "{round}");
            for _ in 0..random(6) + 1 {
                let (row, column) = (random(8) as u32 + 1, random(5) as u32 + 1);
                let book = &mut file.loaded.book;
                match random(8) {
                    0 => book.insert(0, Axis::Rows, row, 1).unwrap(),
                    1 => book.delete(0, Axis::Rows, row, 1).unwrap(),
                    2 => book.insert(0, Axis::Columns, column, 1).unwrap(),
                    3 => book.delete(0, Axis::Columns, column, 1).unwrap(),
                    4 => drop(book.undo().unwrap()),
                    _ => {
                        let text = ["q", "", "1,2", "x\"y", "5"][random(5) as usize];
                        book.type_text(0, Pos::new(row, column), text).unwrap();
                    }
                }
            }
            let again = open(&file.bytes());
            for row in 1..=16 {
                for column in 1..=12 {
                    let at = Pos::new(row, column);
                    let show = |book: &Book| {
                        display(&book.value(0, at), book.cell(0, at).format.as_deref())
                    };
                    let (now, read) = (show(&file.loaded.book), show(&again.loaded.book));
                    assert_eq!(now, read, "{round} {at} {text:?} → {:?}", file.saved());
                }
            }
        }
    }
}
