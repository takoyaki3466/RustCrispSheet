//! だれが・いつ・どのセルを変えたかの記録（N5）。人ごとのファイルに追記する。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rust_crisp_sheet_core::load::{FormulaInput, SheetInput};
use rust_crisp_sheet_core::track::Change;
use rust_crisp_sheet_core::{Axis, Book, Cell, Content, ErrorKind, Kept, Pos, Structure, Value};

use crate::diff::Difference;
use crate::error::Result;
use crate::side::{Side, fnv1a64};

/// 履歴ファイルの1行目に書く形式の版。
const FORMAT_VERSION: &str = "TEJ1";
/// 1件の先頭に付ける印。
const FRAME_PREFIX: &[u8] = b"@REC\t";
/// 壊れた履歴でメモリを使い切らないための上限。
const MAX_FILE_BYTES: u64 = 256 << 20;
const MAX_RECORD_BYTES: usize = 32 << 20;
const MAX_LINE_BYTES: usize = 4 << 20;
const MAX_STRING_BYTES: usize = 2 << 20;
const MAX_STRUCTURES_PER_RECORD: usize = 100_000;
const MAX_ENTRIES_PER_RECORD: usize = 200_000;
const MAX_RECORDS_TOTAL: usize = 200_000;
const MAX_ENTRIES_TOTAL: usize = 2_000_000;

/// 保存1回分の変更の記録。
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub time: SystemTime,
    pub user: String,
    pub outside: bool,
    pub structures: Vec<Structure>,
    pub entries: Vec<Entry>,
    /// 保存した後のファイルの印（中身のハッシュ）。
    pub mark: u64,
}

/// 変わったセル1つ分の記録。
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub sheet: String,
    pub at: Pos,
    pub gone: bool,
    pub before: Cell,
    pub after: Cell,
    pub label: String,
}

/// 履歴の1件を指す位置と、そのセルの今の場所。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub record: usize,
    pub entry: usize,
    /// 今の場所。消えていれば `None`。
    pub now: Option<(String, Pos)>,
}

/// 履歴の絞り込み条件。`None` の項目は絞らない。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub sheet_cell: Option<(String, Pos)>,
    pub user: Option<String>,
    pub since: Option<SystemTime>,
    pub until: Option<SystemTime>,
}

/// 読み込んだ変更履歴と、今の場所から素早く引くための索引。
#[derive(Clone, Debug, Default)]
pub struct Journal {
    pub records: Vec<Record>,
    /// 各シートの今の名前（内部のシート番号順）。
    sheet_names: Vec<String>,
    /// 小文字にした今のシート名から内部のシート番号を引く。
    sheet_ids: HashMap<String, usize>,
    /// 各記録・各セルの、今の場所（内部のシート番号と番地）。
    now: Vec<Vec<Option<(usize, Pos)>>>,
    /// 今の場所ごとの `(record, entry)`（古い順）。
    by_cell: HashMap<(usize, Pos), Vec<(usize, usize)>>,
    /// 記録にあるファイルの印の一覧。
    marks: HashSet<u64>,
}

impl From<Change> for Entry {
    fn from(change: Change) -> Self {
        Self {
            sheet: change.sheet,
            at: change.at,
            gone: change.gone,
            before: change.before,
            after: change.after,
            label: change.label.to_owned(),
        }
    }
}

impl From<Difference> for Entry {
    fn from(diff: Difference) -> Self {
        Self {
            sheet: diff.sheet,
            at: diff.at,
            gone: false,
            before: diff.before,
            after: diff.after,
            label: "ほかのアプリでの変更".to_owned(),
        }
    }
}

/// `writer` 専用の履歴ファイルに、1件を追記する。
pub fn append(side: &Side, writer: &str, record: &Record) -> Result<()> {
    append_with_sheets(side, writer, record, &[])
}

/// 変更前のシート名の並びを添えて追記する。番号だけでなくシート名でも追跡できる。
pub fn append_with_sheets(
    side: &Side,
    writer: &str,
    record: &Record,
    before_sheets: &[String],
) -> Result<()> {
    let dir = side.folder().join("journal");
    fs::create_dir_all(&dir)?;
    let path = dir.join(writer_filename(writer));
    let frame = encode_frame(record, before_sheets);

    match OpenOptions::new().append(true).create_new(true).open(&path) {
        Ok(mut file) => {
            let mut whole = Vec::with_capacity(FORMAT_VERSION.len() + 1 + frame.len());
            whole.extend_from_slice(FORMAT_VERSION.as_bytes());
            whole.push(b'\n');
            whole.extend_from_slice(&frame);
            file.write_all(&whole)?;
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let mut file = OpenOptions::new().append(true).open(&path)?;
            if file.metadata().is_ok_and(|meta| meta.len() == 0) {
                let mut whole = Vec::with_capacity(FORMAT_VERSION.len() + 1 + frame.len());
                whole.extend_from_slice(FORMAT_VERSION.as_bytes());
                whole.push(b'\n');
                whole.extend_from_slice(&frame);
                file.write_all(&whole)?;
            } else {
                file.write_all(&frame)?;
            }
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

impl Journal {
    /// 全員の履歴ファイルを読み込み、時刻の順に並べて今の場所を追跡する。
    pub fn read(side: &Side) -> Result<Self> {
        let dir = side.folder().join("journal");
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        };
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries {
            let path = entry?.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            if name.ends_with(".log") {
                files.push((name.to_owned(), path));
            }
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));

        let mut loaded: Vec<LoadedRecord> = Vec::new();
        let mut total_entries = 0usize;
        for (file_idx, (_, path)) in files.into_iter().enumerate() {
            if loaded.len() >= MAX_RECORDS_TOTAL || total_entries >= MAX_ENTRIES_TOTAL {
                break;
            }
            read_log_file(&path, file_idx, &mut loaded, &mut total_entries)?;
        }
        // 時刻順。同じ時刻のものはファイル内での追記順を保つ。
        loaded.sort_by_key(|item| (item.record.time, item.file_idx, item.seq));
        Ok(Self::build(loaded))
    }

    /// 履歴に出てくる利用者の一覧（重複なし）。
    pub fn users(&self) -> Vec<&str> {
        let mut users: Vec<&str> = self.records.iter().map(|r| r.user.as_str()).collect();
        users.sort_unstable();
        users.dedup();
        users
    }

    /// 条件に合う変更を、新しい順に `limit` 件まで返す。
    pub fn find(&self, query: &Query, limit: usize) -> Vec<Item> {
        if limit == 0 {
            return Vec::new();
        }
        if let Some((sheet, at)) = &query.sheet_cell {
            let Some(&track) = self.sheet_ids.get(&sheet.to_lowercase()) else {
                return Vec::new();
            };
            let Some(list) = self.by_cell.get(&(track, *at)) else {
                return Vec::new();
            };
            let mut found = Vec::new();
            for &(rec, ent) in list.iter().rev() {
                let record = &self.records[rec];
                if query.since.is_some_and(|since| record.time < since) {
                    break;
                }
                if !matches_record(record, query) {
                    continue;
                }
                found.push(Item {
                    record: rec,
                    entry: ent,
                    now: Some((self.sheet_names[track].clone(), *at)),
                });
                if found.len() >= limit {
                    break;
                }
            }
            return found;
        }

        let mut found = Vec::new();
        for (rec, record) in self.records.iter().enumerate().rev() {
            if query.since.is_some_and(|since| record.time < since) {
                break;
            }
            if !matches_record(record, query) {
                continue;
            }
            for ent in (0..record.entries.len()).rev() {
                found.push(Item { record: rec, entry: ent, now: self.now_of(rec, ent) });
                if found.len() >= limit {
                    return found;
                }
            }
        }
        found
    }

    /// 指定したセルの、最後の変更。
    pub fn last(&self, sheet: &str, at: Pos) -> Option<Item> {
        let &track = self.sheet_ids.get(&sheet.to_lowercase())?;
        let &(record, entry) = self.by_cell.get(&(track, at))?.last()?;
        Some(Item { record, entry, now: Some((self.sheet_names[track].clone(), at)) })
    }

    /// 1件の変更の、最後に保存した時点での場所と、変更の前の内容。消えていれば `None`。
    pub fn place(&self, record: usize, entry: usize) -> Option<((String, Pos), &Cell)> {
        let place = self.now_of(record, entry)?;
        Some((place, &self.records.get(record)?.entries.get(entry)?.before))
    }

    /// 指定したファイルの印が、履歴にあるか。
    pub fn knows(&self, mark: u64) -> bool {
        self.marks.contains(&mark)
    }

    fn now_of(&self, rec: usize, ent: usize) -> Option<(String, Pos)> {
        let (track, pos) = self.now.get(rec)?.get(ent).copied().flatten()?;
        Some((self.sheet_names[track].clone(), pos))
    }

    fn build(loaded: Vec<LoadedRecord>) -> Self {
        let mut tracks: Vec<SheetTrack> = Vec::new();
        let mut order: Vec<usize> = Vec::new();
        let mut by_name: HashMap<String, usize> = HashMap::new();
        // 各記録・各セルの、記録時点での内部シート番号と番地。
        let mut placed: Vec<Vec<Option<(usize, Pos)>>> = Vec::with_capacity(loaded.len());
        let mut records: Vec<Record> = Vec::with_capacity(loaded.len());
        let mut marks = HashSet::with_capacity(loaded.len());

        for (rec_idx, item) in loaded.into_iter().enumerate() {
            for (structure, hint) in item.record.structures.iter().zip(item.hints.iter()) {
                apply_structure(
                    rec_idx,
                    structure,
                    hint.as_deref(),
                    &mut tracks,
                    &mut order,
                    &mut by_name,
                );
            }
            let mut rec_placed = Vec::with_capacity(item.record.entries.len());
            for entry in &item.record.entries {
                if entry.gone {
                    rec_placed.push(None);
                    continue;
                }
                let key = entry.sheet.to_lowercase();
                let track = match by_name.get(&key) {
                    Some(&id) => id,
                    None => {
                        let id = tracks.len();
                        tracks.push(SheetTrack::new(entry.sheet.clone()));
                        order.push(id);
                        by_name.insert(key, id);
                        id
                    }
                };
                rec_placed.push(Some((track, entry.at)));
            }
            marks.insert(item.record.mark);
            placed.push(rec_placed);
            records.push(item.record);
        }

        // 各セルを、その記録より後の構造変更で今の場所へ移し、索引を作る。
        let mut now: Vec<Vec<Option<(usize, Pos)>>> = Vec::with_capacity(placed.len());
        let mut by_cell: HashMap<(usize, Pos), Vec<(usize, usize)>> = HashMap::new();
        for (rec_idx, rec_placed) in placed.into_iter().enumerate() {
            let mut rec_now = Vec::with_capacity(rec_placed.len());
            for (ent_idx, spot) in rec_placed.into_iter().enumerate() {
                let moved = spot.and_then(|(track_id, pos)| {
                    let track = &tracks[track_id];
                    if !track.alive {
                        return None;
                    }
                    let row = if track.row_edits.is_empty() {
                        pos.row
                    } else {
                        let start = track.row_edits.partition_point(|e| e.at_record <= rec_idx);
                        move_line(pos.row, &track.row_edits[start..], Axis::Rows.limit())?
                    };
                    let col = if track.col_edits.is_empty() {
                        pos.column
                    } else {
                        let start = track.col_edits.partition_point(|e| e.at_record <= rec_idx);
                        move_line(pos.column, &track.col_edits[start..], Axis::Columns.limit())?
                    };
                    let final_pos = Pos::new(row, col);
                    by_cell.entry((track_id, final_pos)).or_default().push((rec_idx, ent_idx));
                    Some((track_id, final_pos))
                });
                rec_now.push(moved);
            }
            now.push(rec_now);
        }

        let sheet_names = tracks.into_iter().map(|t| t.name).collect();
        Self { records, sheet_names, sheet_ids: by_name, now, by_cell, marks }
    }
}

/// 保存した後の行・列・シートの増減で、場所がどう動いたか。
/// 履歴の場所は最後に保存した時点のものなので、今の表の場所と行き来するのに使う。
#[derive(Clone, Debug, Default)]
pub struct Moves {
    /// シートの、保存した時点と今の名前。新しいシートと消したシートは、片方が `None`。
    names: Vec<(Option<String>, Option<String>)>,
    edits: Vec<(usize, Axis, LineEdit)>,
}

impl Moves {
    /// `base` は、保存した時点のシートの名前。
    pub fn new(base: &[String], structures: &[Structure]) -> Self {
        let mut names: Vec<_> =
            base.iter().map(|name| (Some(name.clone()), Some(name.clone()))).collect();
        let mut order: Vec<usize> = (0..base.len()).collect();
        let mut edits = Vec::new();
        for structure in structures {
            match structure {
                Structure::Insert { sheet, axis, at, count }
                | Structure::Delete { sheet, axis, at, count } => {
                    if let Some(&id) = order.get(*sheet) {
                        let insert = matches!(structure, Structure::Insert { .. });
                        let edit = LineEdit { at_record: 0, at: *at, count: *count, insert };
                        edits.push((id, *axis, edit));
                    }
                }
                Structure::AddSheet { index, name } => {
                    order.insert((*index).min(order.len()), names.len());
                    names.push((None, Some(name.clone())));
                }
                Structure::DeleteSheet { index } if *index < order.len() => {
                    names[order.remove(*index)].1 = None;
                }
                Structure::RenameSheet { index, name } => {
                    if let Some(&id) = order.get(*index) {
                        names[id].1 = Some(name.clone());
                    }
                }
                Structure::MoveSheet { from, to } if *from < order.len() => {
                    let id = order.remove(*from);
                    order.insert((*to).min(order.len()), id);
                }
                Structure::DeleteSheet { .. } | Structure::MoveSheet { .. } => {}
            }
        }
        Self { names, edits }
    }

    /// 保存した時点の場所が、今はどこか。消えていれば `None`。
    pub fn forward(&self, sheet: &str, at: Pos) -> Option<(String, Pos)> {
        let same = |name: &Option<String>| name.as_ref().is_some_and(|name| same_name(name, sheet));
        let Some(id) = self.names.iter().position(|(base, _)| same(base)) else {
            return Some((sheet.to_owned(), at));
        };
        let name = self.names[id].1.clone()?;
        let line = |axis: Axis, line: u32| {
            self.edits_of(id, axis).try_fold(line, |line, edit| {
                move_line(line, std::slice::from_ref(edit), axis.limit())
            })
        };
        Some((name, Pos::new(line(Axis::Rows, at.row)?, line(Axis::Columns, at.column)?)))
    }

    /// 今の場所が、保存した時点ではどこか。後から足した行などなら `None`。
    pub fn back(&self, sheet: &str, at: Pos) -> Option<(String, Pos)> {
        let same = |name: &Option<String>| name.as_ref().is_some_and(|name| same_name(name, sheet));
        let Some(id) = self.names.iter().position(|(_, now)| same(now)) else {
            return Some((sheet.to_owned(), at));
        };
        let name = self.names[id].0.clone()?;
        let line = |axis: Axis, line: u32| {
            self.edits_of(id, axis).rev().try_fold(line, |line, edit| {
                if line < edit.at {
                    Some(line)
                } else if !edit.insert {
                    line.checked_add(edit.count)
                } else if line - edit.at < edit.count {
                    None
                } else {
                    Some(line - edit.count)
                }
            })
        };
        Some((name, Pos::new(line(Axis::Rows, at.row)?, line(Axis::Columns, at.column)?)))
    }

    fn edits_of(&self, id: usize, axis: Axis) -> impl DoubleEndedIterator<Item = &LineEdit> {
        self.edits.iter().filter(move |(i, a, _)| *i == id && *a == axis).map(|(_, _, edit)| edit)
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

fn matches_record(record: &Record, query: &Query) -> bool {
    if query.user.as_deref().is_some_and(|u| record.user != u) {
        return false;
    }
    if query.since.is_some_and(|since| record.time < since) {
        return false;
    }
    if query.until.is_some_and(|until| record.time > until) {
        return false;
    }
    true
}

// ---- 構造変更の追跡 ----

#[derive(Clone, Debug)]
struct LineEdit {
    at_record: usize,
    at: u32,
    count: u32,
    insert: bool,
}

#[derive(Clone, Debug)]
struct SheetTrack {
    name: String,
    alive: bool,
    row_edits: Vec<LineEdit>,
    col_edits: Vec<LineEdit>,
}

impl SheetTrack {
    fn new(name: String) -> Self {
        Self { name, alive: true, row_edits: Vec::new(), col_edits: Vec::new() }
    }
}

fn find_track(
    order: &[usize],
    by_name: &HashMap<String, usize>,
    index: usize,
    hint: Option<&str>,
) -> Option<usize> {
    if let Some(name) = hint.filter(|s| !s.is_empty())
        && let Some(&id) = by_name.get(&name.to_lowercase())
    {
        return Some(id);
    }
    order.get(index).copied()
}

fn apply_structure(
    rec_idx: usize,
    structure: &Structure,
    hint: Option<&str>,
    tracks: &mut Vec<SheetTrack>,
    order: &mut Vec<usize>,
    by_name: &mut HashMap<String, usize>,
) {
    match structure {
        Structure::Insert { sheet, axis, at, count }
        | Structure::Delete { sheet, axis, at, count } => {
            if *count == 0 || *at == 0 || *at > axis.limit() {
                return;
            }
            let Some(track_id) = find_track(order, by_name, *sheet, hint) else { return };
            let edit = LineEdit {
                at_record: rec_idx,
                at: *at,
                count: *count,
                insert: matches!(structure, Structure::Insert { .. }),
            };
            match axis {
                Axis::Rows => tracks[track_id].row_edits.push(edit),
                Axis::Columns => tracks[track_id].col_edits.push(edit),
            }
        }
        Structure::AddSheet { index, name } => {
            let id = tracks.len();
            tracks.push(SheetTrack::new(name.clone()));
            let at = (*index).min(order.len());
            order.insert(at, id);
            by_name.insert(name.to_lowercase(), id);
        }
        Structure::DeleteSheet { index } => {
            let Some(track_id) = find_track(order, by_name, *index, hint) else { return };
            if let Some(pos) = order.iter().position(|&id| id == track_id) {
                order.remove(pos);
            }
            let key = tracks[track_id].name.to_lowercase();
            if by_name.get(&key) == Some(&track_id) {
                by_name.remove(&key);
            }
            tracks[track_id].alive = false;
        }
        Structure::RenameSheet { index, name } => {
            if let Some(track_id) = find_track(order, by_name, *index, hint) {
                let old_key = tracks[track_id].name.to_lowercase();
                if by_name.get(&old_key) == Some(&track_id) {
                    by_name.remove(&old_key);
                }
                tracks[track_id].name.clone_from(name);
                by_name.insert(name.to_lowercase(), track_id);
            } else {
                let id = tracks.len();
                tracks.push(SheetTrack::new(name.clone()));
                let at = (*index).min(order.len());
                order.insert(at, id);
                by_name.insert(name.to_lowercase(), id);
            }
        }
        Structure::MoveSheet { from, to } => {
            let Some(track_id) = find_track(order, by_name, *from, hint) else { return };
            if let Some(pos) = order.iter().position(|&id| id == track_id) {
                order.remove(pos);
                let dest = (*to).min(order.len());
                order.insert(dest, track_id);
            }
        }
    }
}

fn move_line(mut line: u32, edits: &[LineEdit], limit: u32) -> Option<u32> {
    for edit in edits {
        if edit.insert {
            if line >= edit.at {
                line = line.checked_add(edit.count)?;
                if line > limit {
                    return None;
                }
            }
        } else if line >= edit.at {
            if line < edit.at.saturating_add(edit.count) {
                return None;
            }
            line -= edit.count;
        }
    }
    Some(line)
}

// ---- ファイル名の生成 ----

/// `writer` から安全かつ衝突しないログファイル名を作る。
fn writer_filename(writer: &str) -> String {
    let hash = fnv1a64(writer.as_bytes());
    let mut stem = String::new();
    for c in writer.chars() {
        let ok = c.is_ascii_alphanumeric()
            || matches!(c, '-' | '_')
            || (!c.is_ascii() && !c.is_control());
        let safe = if ok { c } else { '_' };
        if stem.len() + safe.len_utf8() > 40 {
            break;
        }
        stem.push(safe);
    }
    let stem = stem.trim_matches(['_', '.']);
    let stem = if stem.is_empty() { "user" } else { stem };
    format!("{stem}-{hash:016x}.log")
}

// ---- 書き出し ----

fn encode_frame(record: &Record, before_sheets: &[String]) -> Vec<u8> {
    let payload = encode_payload(record, before_sheets);
    let checksum = fnv1a64(payload.as_bytes());
    let header = format!("@REC\t{}\t{checksum:016x}\n", payload.len());
    let mut out = Vec::with_capacity(header.len() + payload.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(payload.as_bytes());
    out
}

fn encode_payload(record: &Record, before_sheets: &[String]) -> String {
    let mut out = String::new();
    let (sign, secs, nanos) = split_time(record.time);
    out.push_str(&format!(
        "M\t{sign}{secs}\t{nanos}\t{}\t{}\t{:016x}\n",
        escape(&record.user),
        u8::from(record.outside),
        record.mark
    ));

    // 変更前のシート名が渡されていれば、各構造変更の時点でのシート名を一緒に書く。
    let mut sheets: Vec<Option<String>> = before_sheets.iter().cloned().map(Some).collect();
    for structure in &record.structures {
        match structure {
            Structure::Insert { sheet, axis, at, count } => {
                let name = sheets.get(*sheet).and_then(|s| s.as_deref()).unwrap_or("");
                let axis = if *axis == Axis::Rows { 'r' } else { 'c' };
                out.push_str(&format!("S\ti\t{sheet}\t{}\t{axis}\t{at}\t{count}\n", escape(name)));
            }
            Structure::Delete { sheet, axis, at, count } => {
                let name = sheets.get(*sheet).and_then(|s| s.as_deref()).unwrap_or("");
                let axis = if *axis == Axis::Rows { 'r' } else { 'c' };
                out.push_str(&format!("S\td\t{sheet}\t{}\t{axis}\t{at}\t{count}\n", escape(name)));
            }
            Structure::AddSheet { index, name } => {
                let pos = (*index).min(sheets.len());
                sheets.insert(pos, Some(name.clone()));
                out.push_str(&format!("S\ta\t{index}\t{}\n", escape(name)));
            }
            Structure::DeleteSheet { index } => {
                let name = if *index < sheets.len() {
                    sheets.remove(*index).unwrap_or_default()
                } else {
                    String::new()
                };
                out.push_str(&format!("S\tx\t{index}\t{}\n", escape(&name)));
            }
            Structure::RenameSheet { index, name } => {
                let old = if let Some(slot) = sheets.get_mut(*index) {
                    slot.replace(name.clone()).unwrap_or_default()
                } else {
                    String::new()
                };
                out.push_str(&format!("S\tr\t{index}\t{}\t{}\n", escape(&old), escape(name)));
            }
            Structure::MoveSheet { from, to } => {
                let name = if *from < sheets.len() {
                    let moved = sheets.remove(*from);
                    let dest = (*to).min(sheets.len());
                    let label = moved.clone().unwrap_or_default();
                    sheets.insert(dest, moved);
                    label
                } else {
                    String::new()
                };
                out.push_str(&format!("S\tm\t{from}\t{to}\t{}\n", escape(&name)));
            }
        }
    }

    for entry in &record.entries {
        out.push_str(&format!(
            "E\t{}\t{}\t{}\t{}\t{}\t",
            escape(&entry.sheet),
            entry.at.row,
            entry.at.column,
            u8::from(entry.gone),
            escape(&entry.label),
        ));
        encode_cell(&entry.before, &mut out);
        out.push('\t');
        encode_cell(&entry.after, &mut out);
        out.push('\n');
    }
    out
}

fn encode_cell(cell: &Cell, out: &mut String) {
    match &cell.format {
        None => out.push('-'),
        Some(fmt) => {
            out.push('F');
            out.push_str(&escape(fmt));
        }
    }
    out.push('\t');
    match &cell.content {
        Content::Empty => out.push('e'),
        Content::Number(n) => out.push_str(&format!("n{:016x}", n.to_bits())),
        Content::Text(text) => {
            out.push('t');
            out.push_str(&escape(text));
        }
        Content::Bool(on) => out.push_str(if *on { "b1" } else { "b0" }),
        Content::Error(kind) => {
            out.push('r');
            out.push_str(&encode_error(*kind));
        }
        Content::Formula(text) => {
            out.push('f');
            out.push_str(&escape(text));
        }
        Content::Kept(kept) => {
            let text = escape(&kept.text);
            let mut val = String::new();
            encode_value(&kept.value, &mut val);
            let reason = escape(&kept.reason);
            out.push_str(&format!("k{}:{text}{}:{val}{reason}", text.len(), val.len()));
        }
    }
}

fn encode_value(value: &Value, out: &mut String) {
    match value {
        Value::Empty => out.push('e'),
        Value::Number(n) => out.push_str(&format!("n{:016x}", n.to_bits())),
        Value::Text(text) => {
            out.push('t');
            out.push_str(&escape(text));
        }
        Value::Bool(on) => out.push_str(if *on { "b1" } else { "b0" }),
        Value::Error(kind) => {
            out.push('r');
            out.push_str(&encode_error(*kind));
        }
    }
}

fn encode_error(kind: ErrorKind) -> String {
    match kind {
        ErrorKind::Div => "div".to_owned(),
        ErrorKind::Name => "name".to_owned(),
        ErrorKind::Value => "value".to_owned(),
        ErrorKind::Ref => "ref".to_owned(),
        ErrorKind::Na => "na".to_owned(),
        ErrorKind::Num => "num".to_owned(),
        ErrorKind::Null => "null".to_owned(),
        ErrorKind::Spill => "spill".to_owned(),
        ErrorKind::Calc => "calc".to_owned(),
        ErrorKind::Circ => "circ".to_owned(),
        ErrorKind::NImpl => "nimpl".to_owned(),
        ErrorKind::Cancelled => "cancelled".to_owned(),
        other => escape(&other.to_string()),
    }
}

fn decode_error(code: &str) -> Option<ErrorKind> {
    Some(match code {
        "div" => ErrorKind::Div,
        "name" => ErrorKind::Name,
        "value" => ErrorKind::Value,
        "ref" => ErrorKind::Ref,
        "na" => ErrorKind::Na,
        "num" => ErrorKind::Num,
        "null" => ErrorKind::Null,
        "spill" => ErrorKind::Spill,
        "calc" => ErrorKind::Calc,
        "circ" => ErrorKind::Circ,
        "nimpl" => ErrorKind::NImpl,
        "cancelled" => ErrorKind::Cancelled,
        other => ErrorKind::try_parse(&unescape(other)?)?,
    })
}

fn split_time(time: SystemTime) -> (char, u64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => ('+', d.as_secs(), d.subsec_nanos()),
        Err(error) => {
            let d = error.duration();
            ('-', d.as_secs(), d.subsec_nanos())
        }
    }
}

fn join_time(signed_secs: &str, nanos_str: &str) -> Option<SystemTime> {
    let (negative, digits) = if let Some(rest) = signed_secs.strip_prefix('+') {
        (false, rest)
    } else {
        (true, signed_secs.strip_prefix('-')?)
    };
    let secs: u64 = digits.parse().ok()?;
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
    if text.len() > MAX_STRING_BYTES {
        return None;
    }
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
        if out.len() > MAX_STRING_BYTES {
            return None;
        }
    }
    Some(out)
}

// ---- 読み込み ----

struct LoadedRecord {
    file_idx: usize,
    seq: usize,
    record: Record,
    /// `record.structures` と同じ長さの、記録時のシート名。
    hints: Vec<Option<String>>,
}

fn read_log_file(
    path: &Path,
    file_idx: usize,
    out: &mut Vec<LoadedRecord>,
    total_entries: &mut usize,
) -> Result<()> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let file_len = file.metadata()?.len().min(MAX_FILE_BYTES);
    if file_len == 0 {
        return Ok(());
    }
    let mut reader = BufReader::with_capacity(1 << 16, file);
    let mut line = Vec::new();
    if read_line_limited(&mut reader, &mut line, 64)? == 0 {
        return Ok(());
    }
    let first = std::str::from_utf8(&line).ok().map(|s| s.trim_end_matches(['\r', '\n']));
    if first != Some(FORMAT_VERSION) {
        return Ok(());
    }

    let mut payload = Vec::new();
    let mut seq = 0usize;
    loop {
        if out.len() >= MAX_RECORDS_TOTAL || *total_entries >= MAX_ENTRIES_TOTAL {
            break;
        }
        let here = reader.stream_position()?;
        if here >= file_len {
            break;
        }
        let read = read_line_limited(&mut reader, &mut line, MAX_LINE_BYTES)?;
        if read == 0 {
            break;
        }
        let mut parsed = None;
        let mut from = 0;
        while let Some(rel) = find_subslice(&line[from..], FRAME_PREFIX) {
            let start = from + rel;
            if let Some(header) = parse_frame_header(&line[start..]) {
                parsed = Some(header);
                break;
            }
            from = start + FRAME_PREFIX.len();
        }
        let Some((len, checksum)) = parsed else { continue };
        let after_header = reader.stream_position()?;
        let end = after_header.saturating_add(len as u64);
        if len == 0 || len > MAX_RECORD_BYTES || end > file_len {
            continue;
        }
        payload.resize(len, 0);
        if reader.read_exact(&mut payload).is_err() {
            let _ = reader.seek(SeekFrom::Start(after_header));
            continue;
        }
        if fnv1a64(&payload) != checksum {
            let _ = reader.seek(SeekFrom::Start(after_header));
            continue;
        }
        let Ok(text) = std::str::from_utf8(&payload) else {
            let _ = reader.seek(SeekFrom::Start(after_header));
            continue;
        };
        let Some((record, hints)) = parse_payload(text) else {
            let _ = reader.seek(SeekFrom::Start(after_header));
            continue;
        };
        if total_entries.saturating_add(record.entries.len()) > MAX_ENTRIES_TOTAL {
            break;
        }
        *total_entries += record.entries.len();
        out.push(LoadedRecord { file_idx, seq, record, hints });
        seq += 1;
    }
    Ok(())
}

fn read_line_limited<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    buf.clear();
    let mut total = 0;
    while total < limit {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let take_max = (limit - total).min(available.len());
        let slice = &available[..take_max];
        if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
            let take = nl + 1;
            buf.extend_from_slice(&slice[..take]);
            reader.consume(take);
            total += take;
            break;
        }
        buf.extend_from_slice(slice);
        reader.consume(take_max);
        total += take_max;
    }
    Ok(total)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn parse_frame_header(line: &[u8]) -> Option<(usize, u64)> {
    let text = std::str::from_utf8(line).ok()?.trim_end_matches(['\r', '\n']);
    let rest = text.strip_prefix("@REC\t")?;
    let (len_str, crc_str) = rest.split_once('\t')?;
    if crc_str.len() != 16 {
        return None;
    }
    let len = len_str.parse::<usize>().ok()?;
    let crc = u64::from_str_radix(crc_str, 16).ok()?;
    Some((len, crc))
}

fn parse_payload(text: &str) -> Option<(Record, Vec<Option<String>>)> {
    let mut lines = text.lines();
    let meta = lines.next()?;
    let mut parts = meta.split('\t');
    if parts.next()? != "M" {
        return None;
    }
    let time = join_time(parts.next()?, parts.next()?)?;
    let user = unescape(parts.next()?)?;
    let outside = parse_bool01(parts.next()?)?;
    let mark = u64::from_str_radix(parts.next()?, 16).ok()?;
    if parts.next().is_some() {
        return None;
    }

    let mut structures = Vec::new();
    let mut hints = Vec::new();
    let mut entries = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        match fields.next()? {
            "S" => {
                if structures.len() >= MAX_STRUCTURES_PER_RECORD {
                    return None;
                }
                let (structure, hint) = parse_structure(&mut fields)?;
                if fields.next().is_some() {
                    return None;
                }
                structures.push(structure);
                hints.push(hint);
            }
            "E" => {
                if entries.len() >= MAX_ENTRIES_PER_RECORD {
                    return None;
                }
                let entry = parse_entry(&mut fields)?;
                if fields.next().is_some() {
                    return None;
                }
                entries.push(entry);
            }
            _ => return None,
        }
    }
    Some((Record { time, user, outside, structures, entries, mark }, hints))
}

fn parse_structure<'a>(
    fields: &mut impl Iterator<Item = &'a str>,
) -> Option<(Structure, Option<String>)> {
    let kind = fields.next()?;
    match kind {
        "i" | "d" => {
            let sheet: usize = fields.next()?.parse().ok()?;
            let name = unescape(fields.next()?)?;
            let axis = match fields.next()? {
                "r" => Axis::Rows,
                "c" => Axis::Columns,
                _ => return None,
            };
            let at: u32 = fields.next()?.parse().ok()?;
            let count: u32 = fields.next()?.parse().ok()?;
            if at == 0 || at > axis.limit() || count > axis.limit() {
                return None;
            }
            let structure = if kind == "i" {
                Structure::Insert { sheet, axis, at, count }
            } else {
                Structure::Delete { sheet, axis, at, count }
            };
            Some((structure, (!name.is_empty()).then_some(name)))
        }
        "a" => {
            let index: usize = fields.next()?.parse().ok()?;
            let name = unescape(fields.next()?)?;
            Some((Structure::AddSheet { index, name }, None))
        }
        "x" => {
            let index: usize = fields.next()?.parse().ok()?;
            let name = unescape(fields.next()?)?;
            Some((Structure::DeleteSheet { index }, (!name.is_empty()).then_some(name)))
        }
        "r" => {
            let index: usize = fields.next()?.parse().ok()?;
            let old = unescape(fields.next()?)?;
            let name = unescape(fields.next()?)?;
            Some((Structure::RenameSheet { index, name }, (!old.is_empty()).then_some(old)))
        }
        "m" => {
            let from: usize = fields.next()?.parse().ok()?;
            let to: usize = fields.next()?.parse().ok()?;
            let name = unescape(fields.next()?)?;
            Some((Structure::MoveSheet { from, to }, (!name.is_empty()).then_some(name)))
        }
        _ => None,
    }
}

fn parse_entry<'a>(fields: &mut impl Iterator<Item = &'a str>) -> Option<Entry> {
    let sheet = unescape(fields.next()?)?;
    if sheet.is_empty() {
        return None;
    }
    let row: u32 = fields.next()?.parse().ok()?;
    let column: u32 = fields.next()?.parse().ok()?;
    let at = Pos::new(row, column);
    if !at.is_valid() {
        return None;
    }
    let gone = parse_bool01(fields.next()?)?;
    let label = unescape(fields.next()?)?;
    let before = decode_cell(fields.next()?, fields.next()?)?;
    let after = decode_cell(fields.next()?, fields.next()?)?;
    Some(Entry { sheet, at, gone, before, after, label })
}

fn parse_bool01(s: &str) -> Option<bool> {
    match s {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn decode_cell(fmt_str: &str, content_str: &str) -> Option<Cell> {
    let format =
        if fmt_str == "-" { None } else { Some(Arc::from(unescape(fmt_str.strip_prefix('F')?)?)) };
    let mut chars = content_str.chars();
    let tag = chars.next()?;
    let rest = chars.as_str();
    let content = match tag {
        'e' if rest.is_empty() => Content::Empty,
        'n' => Content::Number(decode_f64(rest)?),
        't' => Content::Text(unescape(rest)?),
        'b' => Content::Bool(parse_bool01(rest)?),
        'r' => Content::Error(decode_error(rest)?),
        'f' => Content::Formula(unescape(rest)?),
        'k' => Content::Kept(decode_kept(rest)?),
        _ => return None,
    };
    Some(Cell { content, format })
}

fn decode_value(s: &str) -> Option<Value> {
    let mut chars = s.chars();
    let tag = chars.next()?;
    let rest = chars.as_str();
    Some(match tag {
        'e' if rest.is_empty() => Value::Empty,
        'n' => Value::Number(decode_f64(rest)?),
        't' => Value::Text(unescape(rest)?),
        'b' => Value::Bool(parse_bool01(rest)?),
        'r' => Value::Error(decode_error(rest)?),
        _ => return None,
    })
}

fn decode_f64(hex: &str) -> Option<f64> {
    if hex.len() != 16 {
        return None;
    }
    let bits = u64::from_str_radix(hex, 16).ok()?;
    Some(f64::from_bits(bits))
}

fn decode_kept(rest: &str) -> Option<Arc<Kept>> {
    let (text_len_str, after_text_len) = rest.split_once(':')?;
    let text_len: usize = text_len_str.parse().ok()?;
    let esc_text = after_text_len.get(..text_len)?;
    let after_text = after_text_len.get(text_len..)?;
    let (val_len_str, after_val_len) = after_text.split_once(':')?;
    let val_len: usize = val_len_str.parse().ok()?;
    let enc_val = after_val_len.get(..val_len)?;
    let esc_reason = after_val_len.get(val_len..)?;

    let text = unescape(esc_text)?;
    let value = decode_value(enc_val)?;
    let reason = unescape(esc_reason)?;
    make_kept(text, value, reason)
}

/// `Kept` の非公開の欄を初期値のままにして、文字・値・理由だけを入れ替える。
fn make_kept(text: String, value: Value, reason: String) -> Option<Arc<Kept>> {
    static TEMPLATE: OnceLock<Option<Kept>> = OnceLock::new();
    let base = TEMPLATE.get_or_init(|| {
        let sheet = SheetInput {
            name: "S".to_owned(),
            formulas: vec![FormulaInput {
                at: Pos::new(1, 1),
                text: "=NOSUCHFUNCTION()".to_owned(),
                value: Value::Empty,
                array: false,
                fixed: None,
                spread: Vec::new(),
            }],
            ..SheetInput::default()
        };
        let book = Book::load(vec![sheet], Vec::new()).ok()?;
        let (_, kept) = book.kept(0).next()?;
        Some(kept.clone())
    });
    let mut kept = base.as_ref()?.clone();
    kept.text = text;
    kept.value = value;
    kept.reason = reason;
    Some(Arc::new(kept))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("te-journal-{tag}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn side(&self) -> Side {
            Side::create(&self.0.join("book.xlsx")).unwrap()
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

    fn cell_entry(sheet: &str, row: u32, col: u32, before: Cell, after: Cell) -> Entry {
        Entry {
            sheet: sheet.to_owned(),
            at: Pos::new(row, col),
            gone: false,
            before,
            after,
            label: "入力".to_owned(),
        }
    }

    #[test]
    fn round_trip_all_cells_special_text_and_extreme_numbers() {
        let dir = TempDir::new("roundtrip");
        let side = dir.side();
        let kept = make_kept(
            "=[1]Sheet1!A1+A2\t\\改行\n".to_owned(),
            Value::Number(-0.0),
            "外のブック".to_owned(),
        )
        .unwrap();
        let extreme_nums = [
            0.0_f64,
            -0.0_f64,
            f64::MIN,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            f64::EPSILON,
            1e-308,
            -1e308,
            0.1 + 0.2,
        ];
        let mut entries = vec![
            cell_entry(
                "売上\t表\\1",
                1,
                1,
                Cell::default(),
                Cell {
                    content: Content::Text("あ\tい\nう\r\n\\t\\n\\\\".to_owned()),
                    format: Some("@".into()),
                },
            ),
            cell_entry(
                "売上\t表\\1",
                1,
                2,
                Cell { content: Content::Bool(false), format: Some("#,##0".into()) },
                Cell { content: Content::Bool(true), format: None },
            ),
            cell_entry(
                "売上\t表\\1",
                1,
                3,
                Cell { content: Content::Error(ErrorKind::Div), format: None },
                Cell { content: Content::Error(ErrorKind::Spill), format: None },
            ),
            cell_entry(
                "売上\t表\\1",
                1,
                4,
                Cell { content: Content::Error(ErrorKind::Circ), format: None },
                Cell { content: Content::Error(ErrorKind::Cancelled), format: None },
            ),
            cell_entry(
                "売上\t表\\1",
                1,
                5,
                Cell {
                    content: Content::Formula("=SUM(A1:A10)".to_owned()),
                    format: Some("0.00".into()),
                },
                Cell { content: Content::Kept(kept), format: Some("yyyy/mm/dd".into()) },
            ),
        ];
        for (i, &num) in extreme_nums.iter().enumerate() {
            entries.push(cell_entry(
                "数",
                i as u32 + 1,
                1,
                Cell::from(Content::Number(-num)),
                Cell::from(Content::Number(num)),
            ));
        }

        let record = Record {
            time: t(1_700_000_000) + Duration::from_nanos(123_456_700),
            user: "山田\\太郎\tPC".to_owned(),
            outside: true,
            structures: Vec::new(),
            entries,
            mark: 0x0123_4567_89ab_cdef,
        };
        append(&side, "山田/PC:1", &record).unwrap();

        let journal = Journal::read(&side).unwrap();
        assert_eq!(journal.records.len(), 1);
        assert!(journal.knows(0x0123_4567_89ab_cdef));
        assert!(!journal.knows(999));
        let got = &journal.records[0];
        assert_eq!(got.time, record.time);
        assert_eq!(got.user, record.user);
        assert_eq!(got.outside, record.outside);
        assert_eq!(got.mark, record.mark);
        assert_eq!(got.entries.len(), record.entries.len());
        for (a, b) in got.entries.iter().zip(record.entries.iter()) {
            assert_eq!(a, b);
            if let (Content::Number(na), Content::Number(nb)) = (&a.after.content, &b.after.content)
            {
                assert_eq!(na.to_bits(), nb.to_bits());
            }
            if let (Content::Kept(ka), Content::Kept(kb)) = (&a.after.content, &b.after.content) {
                assert_eq!(ka.text, kb.text);
                assert_eq!(ka.value, kb.value);
                if let (Value::Number(va), Value::Number(vb)) = (&ka.value, &kb.value) {
                    assert_eq!(va.to_bits(), vb.to_bits());
                }
            }
        }
    }

    #[test]
    fn from_change_and_difference() {
        let change = Change {
            sheet: "Sheet1".to_owned(),
            at: Pos::new(2, 3),
            gone: true,
            before: Cell::from(Content::Number(1.0)),
            after: Cell::default(),
            label: "行の削除",
        };
        let e1 = Entry::from(change);
        assert!(e1.gone);
        assert_eq!(e1.label, "行の削除");

        let diff = Difference {
            sheet: "Sheet1".to_owned(),
            at: Pos::new(1, 1),
            before: Cell::from(Content::Text("前".to_owned())),
            after: Cell::from(Content::Text("後".to_owned())),
        };
        let e2 = Entry::from(diff);
        assert!(!e2.gone);
        assert_eq!(e2.label, "ほかのアプリでの変更");
    }

    #[test]
    fn two_writers_append_concurrently_without_collision() {
        let dir = TempDir::new("concurrent");
        let side = dir.side();
        // 記号だけ違う2人でも別ファイルになる。
        assert_ne!(writer_filename("a/b"), writer_filename("a:b"));
        assert_ne!(writer_filename("Alice"), writer_filename("alice"));

        let s1 = side.clone();
        let s2 = side.clone();
        let h1 = std::thread::spawn(move || {
            for i in 0..50u64 {
                let rec = Record {
                    time: t(1_000 + i * 2),
                    user: "Alice".to_owned(),
                    outside: false,
                    structures: Vec::new(),
                    entries: vec![cell_entry(
                        "Sheet1",
                        i as u32 + 1,
                        1,
                        Cell::default(),
                        Cell::from(Content::Number(i as f64)),
                    )],
                    mark: 100 + i,
                };
                append(&s1, "Alice/PC1", &rec).unwrap();
            }
        });
        let h2 = std::thread::spawn(move || {
            for i in 0..50u64 {
                let rec = Record {
                    time: t(1_001 + i * 2),
                    user: "Bob".to_owned(),
                    outside: false,
                    structures: Vec::new(),
                    entries: vec![cell_entry(
                        "Sheet1",
                        i as u32 + 1,
                        2,
                        Cell::default(),
                        Cell::from(Content::Number(i as f64)),
                    )],
                    mark: 200 + i,
                };
                append(&s2, "Bob/PC2", &rec).unwrap();
            }
        });
        h1.join().unwrap();
        h2.join().unwrap();

        let journal = Journal::read(&side).unwrap();
        assert_eq!(journal.records.len(), 100);
        assert_eq!(journal.users(), vec!["Alice", "Bob"]);
        for w in journal.records.windows(2) {
            assert!(w[0].time <= w[1].time);
        }
    }

    #[test]
    fn truncated_corrupt_and_huge_length_records_are_skipped() {
        let dir = TempDir::new("damaged");
        let side = dir.side();
        let r1 = Record {
            time: t(100),
            user: "u1".to_owned(),
            outside: false,
            structures: Vec::new(),
            entries: vec![cell_entry("S", 1, 1, Cell::default(), Cell::from(Content::Number(1.0)))],
            mark: 1,
        };
        let r2 = Record {
            time: t(200),
            user: "u1".to_owned(),
            outside: false,
            structures: Vec::new(),
            entries: vec![cell_entry("S", 2, 1, Cell::default(), Cell::from(Content::Number(2.0)))],
            mark: 2,
        };
        let r3 = Record {
            time: t(300),
            user: "u1".to_owned(),
            outside: false,
            structures: Vec::new(),
            entries: vec![cell_entry("S", 3, 1, Cell::default(), Cell::from(Content::Number(3.0)))],
            mark: 3,
        };
        append(&side, "u1", &r1).unwrap();
        let log_path = side.folder().join("journal").join(writer_filename("u1"));
        let mut raw = fs::read(&log_path).unwrap();
        // 1) 途中で切れた件（改行なし）
        let frame2 = encode_frame(&r2, &[]);
        raw.extend_from_slice(&frame2[..frame2.len() / 2]);
        // 2) 巨大な長さの指定
        raw.extend_from_slice(b"\n@REC\t999999999999\t0000000000000000\nM\t+1\t0\tx\t0\t1\n");
        // 3) 検査の値が合わない壊れた件
        let mut bad = encode_frame(&r2, &[]);
        let last = bad.len() - 2;
        bad[last] ^= 0x01;
        raw.extend_from_slice(&bad);
        // 4) 後ろに続く正常な件
        raw.extend_from_slice(&encode_frame(&r3, &[]));
        fs::write(&log_path, raw).unwrap();

        let journal = Journal::read(&side).unwrap();
        assert_eq!(journal.records.len(), 2);
        assert_eq!(journal.records[0].mark, 1);
        assert_eq!(journal.records[1].mark, 3);
        assert!(journal.last("S", Pos::new(1, 1)).is_some());
        assert!(journal.last("S", Pos::new(2, 1)).is_none());
        assert!(journal.last("S", Pos::new(3, 1)).is_some());
    }

    #[test]
    fn tracks_positions_across_inserts_deletes_and_sheet_changes() {
        let dir = TempDir::new("track");
        let side = dir.side();

        // 1: Sheet1 の A3 と B2 を編集
        append_with_sheets(
            &side,
            "alice",
            &Record {
                time: t(10),
                user: "alice".to_owned(),
                outside: false,
                structures: Vec::new(),
                entries: vec![
                    cell_entry("Sheet1", 3, 1, Cell::default(), Cell::from(Content::Number(10.0))),
                    cell_entry("Sheet1", 2, 2, Cell::default(), Cell::from(Content::Number(20.0))),
                ],
                mark: 1,
            },
            &["Sheet1".to_owned()],
        )
        .unwrap();

        // 2: 2行目に2行挿入（A3 -> A5, B2 -> B4）、シート名変更 Sheet1 -> 売上、先頭に表紙を追加
        append_with_sheets(
            &side,
            "bob",
            &Record {
                time: t(20),
                user: "bob".to_owned(),
                outside: false,
                structures: vec![
                    Structure::Insert { sheet: 0, axis: Axis::Rows, at: 2, count: 2 },
                    Structure::RenameSheet { index: 0, name: "売上".to_owned() },
                    Structure::AddSheet { index: 0, name: "表紙".to_owned() },
                ],
                entries: vec![cell_entry(
                    "売上",
                    5,
                    1,
                    Cell::from(Content::Number(10.0)),
                    Cell::from(Content::Number(99.0)),
                )],
                mark: 2,
            },
            &["Sheet1".to_owned()],
        )
        .unwrap();

        // 3: シート移動（表紙を後ろへ）してから、売上の4行目を削除（B4 が消え、A5 -> A4 に詰まる）
        append_with_sheets(
            &side,
            "alice",
            &Record {
                time: t(30),
                user: "alice".to_owned(),
                outside: false,
                structures: vec![
                    Structure::MoveSheet { from: 0, to: 1 },
                    Structure::Delete { sheet: 0, axis: Axis::Rows, at: 4, count: 1 },
                ],
                entries: Vec::new(),
                mark: 3,
            },
            &["表紙".to_owned(), "売上".to_owned()],
        )
        .unwrap();

        let journal = Journal::read(&side).unwrap();
        // A3 -> A5 -> A4、最新の変更者は bob（record 1）
        let last = journal.last("売上", Pos::new(4, 1)).unwrap();
        assert_eq!(last.record, 1);
        assert_eq!(last.now, Some(("売上".to_owned(), Pos::new(4, 1))));
        // 旧シート名では引けない
        assert!(journal.last("Sheet1", Pos::new(3, 1)).is_none());
        // B2 -> B4 は削除されたので last に出ない
        assert!(journal.last("売上", Pos::new(4, 2)).is_none());

        // セル絞り込み：A4 の履歴は新しい順（bob -> alice）
        let by_cell = journal.find(
            &Query { sheet_cell: Some(("売上".to_owned(), Pos::new(4, 1))), ..Query::default() },
            10,
        );
        assert_eq!(by_cell.len(), 2);
        assert_eq!(by_cell[0].record, 1);
        assert_eq!(by_cell[1].record, 0);

        // 人・期間・件数での絞り込み
        let by_user =
            journal.find(&Query { user: Some("alice".to_owned()), ..Query::default() }, 10);
        assert_eq!(by_user.len(), 2);
        let by_time =
            journal.find(&Query { since: Some(t(15)), until: Some(t(25)), ..Query::default() }, 10);
        assert_eq!(by_time.len(), 1);
        assert_eq!(by_time[0].record, 1);
        let limited = journal.find(&Query::default(), 1);
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].record, 1);
    }

    #[test]
    fn sheet_deletion_clears_now_even_if_readded() {
        let dir = TempDir::new("del_sheet");
        let side = dir.side();
        append(
            &side,
            "alice",
            &Record {
                time: t(10),
                user: "alice".to_owned(),
                outside: false,
                structures: Vec::new(),
                entries: vec![cell_entry(
                    "S1",
                    1,
                    1,
                    Cell::default(),
                    Cell::from(Content::Number(1.0)),
                )],
                mark: 1,
            },
        )
        .unwrap();
        append(
            &side,
            "alice",
            &Record {
                time: t(20),
                user: "alice".to_owned(),
                outside: false,
                structures: vec![
                    Structure::DeleteSheet { index: 0 },
                    Structure::AddSheet { index: 0, name: "S1".to_owned() },
                ],
                entries: Vec::new(),
                mark: 2,
            },
        )
        .unwrap();
        let journal = Journal::read(&side).unwrap();
        assert!(journal.last("S1", Pos::new(1, 1)).is_none());
        let all = journal.find(&Query::default(), 10);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].now, None);
    }

    #[test]
    fn places_follow_unsaved_moves_both_ways() {
        let base = ["A".to_owned(), "B".to_owned()];
        let structures = [
            Structure::Insert { sheet: 0, axis: Axis::Rows, at: 3, count: 2 },
            Structure::MoveSheet { from: 0, to: 1 },
            Structure::Delete { sheet: 1, axis: Axis::Columns, at: 2, count: 1 },
            Structure::RenameSheet { index: 1, name: "C".to_owned() },
            Structure::AddSheet { index: 0, name: "N".to_owned() },
            Structure::DeleteSheet { index: 1 },
        ];
        let moves = Moves::new(&base, &structures);
        assert_eq!(moves.forward("a", Pos::new(3, 3)), Some(("C".to_owned(), Pos::new(5, 2))));
        assert_eq!(moves.back("C", Pos::new(5, 2)), Some(("A".to_owned(), Pos::new(3, 3))));
        assert_eq!(moves.forward("A", Pos::new(1, 2)), None);
        assert_eq!(moves.back("C", Pos::new(4, 1)), None);
        assert_eq!(moves.forward("B", Pos::new(1, 1)), None);
        assert_eq!(moves.back("N", Pos::new(1, 1)), None);
        let still = Moves::new(&base, &[]);
        assert_eq!(still.forward("B", Pos::new(9, 9)), Some(("B".to_owned(), Pos::new(9, 9))));
    }
}
