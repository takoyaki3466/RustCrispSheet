//! 読み込んだ後に、行・列・シートがどう動いたか。
//!
//! 元のファイルにだけある内容（グラフの範囲など）を、保存のときに今の場所へ合わせるために使う。

use crate::address::{Axis, Pos};
use crate::refs::{Line, Shape, quote_sheet, rewrite};

/// 行・列・シートの構造を変えた操作。番号は、その操作の時点のもの。
#[derive(Clone, Debug, PartialEq)]
pub enum Structure {
    Insert { sheet: usize, axis: Axis, at: u32, count: u32 },
    Delete { sheet: usize, axis: Axis, at: u32, count: u32 },
    AddSheet { index: usize, name: String },
    DeleteSheet { index: usize },
    RenameSheet { index: usize, name: String },
    MoveSheet { from: usize, to: usize },
}

/// 両端を含む範囲。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub first: Pos,
    pub last: Pos,
}

impl Area {
    pub fn cell(at: Pos) -> Self {
        Self { first: at, last: at }
    }

    /// 「A1」「A1:B3」「A:C」「2:5」の形を読む。
    pub fn parse(text: &str) -> Option<Self> {
        let mut found = None;
        let rest = rewrite(text, |reference| {
            if reference.prefix.is_empty() && found.is_none() {
                found = reference.shape;
            }
            Some(String::new())
        });
        rest.is_empty().then_some(found?).map(Self::from)
    }

    pub fn contains(self, at: Pos) -> bool {
        (self.first.row..=self.last.row).contains(&at.row)
            && (self.first.column..=self.last.column).contains(&at.column)
    }
}

impl From<Shape> for Area {
    fn from(shape: Shape) -> Self {
        let area = |rows: [u32; 2], columns: [u32; 2]| Self {
            first: Pos::new(rows[0].min(rows[1]), columns[0].min(columns[1])),
            last: Pos::new(rows[0].max(rows[1]), columns[0].max(columns[1])),
        };
        match shape {
            Shape::Cell { row, column } => area([row.at; 2], [column.at; 2]),
            Shape::Area { rows, columns } => area(rows.map(|l| l.at), columns.map(|l| l.at)),
            Shape::Rows(rows) => area(rows.map(|l| l.at), [1, Axis::Columns.limit()]),
            Shape::Columns(columns) => area([1, Axis::Rows.limit()], columns.map(|l| l.at)),
        }
    }
}

impl std::fmt::Display for Area {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.first == self.last {
            write!(f, "{}", self.first)
        } else {
            write!(f, "{}:{}", self.first, self.last)
        }
    }
}

#[derive(Clone, Debug)]
struct LineEdit {
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
}

#[derive(Clone, Debug)]
struct Track {
    first_name: String,
    name: String,
    edits: Vec<LineEdit>,
}

/// 初めのシートの並びから、今の並びへの対応。シートは「初めの番号」で指す。
#[derive(Clone, Debug)]
pub struct Layout {
    tracks: Vec<Track>,
    /// 初めからあったシートの数。後ろの `tracks` は、後で足したもの。
    originals: usize,
    /// 今の並び。`tracks` の番号を持つ。
    order: Vec<usize>,
}

impl Layout {
    pub fn new(names: impl IntoIterator<Item = String>) -> Self {
        let tracks: Vec<_> = names
            .into_iter()
            .map(|name| Track { first_name: name.clone(), name, edits: Vec::new() })
            .collect();
        Self { originals: tracks.len(), order: (0..tracks.len()).collect(), tracks }
    }

    pub fn apply(&mut self, change: &Structure) {
        let mut line = |sheet: usize, axis: &Axis, at: &u32, count: &u32, insert| {
            let edit = LineEdit { axis: *axis, at: *at, count: *count, insert };
            self.tracks[self.order[sheet]].edits.push(edit);
        };
        match change {
            Structure::Insert { sheet, axis, at, count } => line(*sheet, axis, at, count, true),
            Structure::Delete { sheet, axis, at, count } => line(*sheet, axis, at, count, false),
            Structure::AddSheet { index, name } => {
                self.order.insert(*index, self.tracks.len());
                self.tracks.push(Track {
                    first_name: name.clone(),
                    name: name.clone(),
                    edits: Vec::new(),
                });
            }
            Structure::DeleteSheet { index } => {
                self.order.remove(*index);
            }
            Structure::RenameSheet { index, name } => {
                self.tracks[self.order[*index]].name.clone_from(name);
            }
            Structure::MoveSheet { from, to } => {
                let sheet = self.order.remove(*from);
                self.order.insert(*to, sheet);
            }
        }
    }

    /// 今の並びを初めの並びとした、新しい対応。
    pub fn rebased(&self) -> Self {
        Self::new(self.order.iter().map(|track| self.tracks[*track].name.clone()))
    }

    /// 何も動いていない。
    pub fn is_unchanged(&self) -> bool {
        self.originals == self.tracks.len()
            && self.order.iter().copied().eq(0..self.originals)
            && self.tracks.iter().all(|t| t.edits.is_empty() && t.name == t.first_name)
    }

    /// 初めの番号のシートの、今の番号。削除されていれば `None`。
    pub fn now(&self, first: usize) -> Option<usize> {
        self.order.iter().position(|track| *track == first)
    }

    /// 今の番号のシートの、初めの番号。後で足したシートなら `None`。
    pub fn first(&self, now: usize) -> Option<usize> {
        self.order.get(now).copied().filter(|track| *track < self.originals)
    }

    /// 初めの名前から、初めの番号を引く。
    pub fn find(&self, first_name: &str) -> Option<usize> {
        let wanted = first_name.to_lowercase();
        self.tracks[..self.originals].iter().position(|t| t.first_name.to_lowercase() == wanted)
    }

    /// 今の名前。削除されていれば `None`。
    pub fn name(&self, first: usize) -> Option<&str> {
        self.now(first).map(|_| self.tracks[first].name.as_str())
    }

    /// 行か列が動いたか。
    pub fn lines_moved(&self, first: usize) -> bool {
        self.tracks.get(first).is_some_and(|track| !track.edits.is_empty())
    }

    pub fn pos(&self, first: usize, at: Pos) -> Option<Pos> {
        self.tracks[first].edits.iter().try_fold(at, |at, edit| {
            if edit.insert {
                Some(edit.axis.after_insert(at, edit.at, edit.count)).filter(|at| at.is_valid())
            } else {
                edit.axis.after_delete(at, edit.at, edit.count)
            }
        })
    }

    pub fn area(&self, first: usize, area: Area) -> Option<Area> {
        let rows = self.span(first, Axis::Rows, [area.first.row, area.last.row])?;
        let columns = self.span(first, Axis::Columns, [area.first.column, area.last.column])?;
        Some(Area { first: Pos::new(rows[0], columns[0]), last: Pos::new(rows[1], columns[1]) })
    }

    /// 両端を含む行（または列）の並び。一部が消えれば縮み、すべて消えれば `None`。
    pub fn span(&self, first: usize, axis: Axis, span: [u32; 2]) -> Option<[u32; 2]> {
        // 列全体・行全体は、いつも全体のまま。
        if span == [1, axis.limit()] {
            return Some(span);
        }
        let mut edits = self.tracks[first].edits.iter().filter(|edit| edit.axis == axis);
        edits.try_fold(span, |[mut start, mut end], edit| {
            if edit.insert {
                start += if start >= edit.at { edit.count } else { 0 };
                end += if end >= edit.at { edit.count } else { 0 };
                (start <= axis.limit()).then(|| [start, end.min(axis.limit())])
            } else {
                let last = edit.at + edit.count - 1;
                if start >= edit.at {
                    start = if start > last { start - edit.count } else { edit.at };
                }
                if end >= edit.at {
                    end = if end > last { end - edit.count } else { edit.at - 1 };
                }
                (start <= end).then_some([start, end])
            }
        })
    }

    /// 今の行（または列）。消えていれば、すぐ後ろに来たもの。
    pub fn nearest(&self, first: usize, axis: Axis, line: u32) -> u32 {
        let edits = self.tracks[first].edits.iter().filter(|edit| edit.axis == axis);
        edits.fold(line, |line, edit| {
            if line < edit.at {
                line
            } else if edit.insert {
                (line + edit.count).min(axis.limit())
            } else {
                line.saturating_sub(edit.count).max(edit.at)
            }
        })
    }

    /// 初めのファイルにあった数式を、今の場所に合わせて書き直す。
    /// `home` は、シートの指定のない参照が指すシート。
    pub fn formula(&self, text: &str, home: Option<usize>) -> String {
        rewrite(text, |found| {
            if found.external {
                return None;
            }
            let new_name = |name: &str| -> Option<String> {
                let track = self.find(name)?;
                Some(self.name(track)?.to_owned())
            };
            let Some(name) = &found.sheet else {
                let home = home?;
                let shape = found.shape?;
                let moved = self.shape(home, shape);
                return (moved != Some(shape))
                    .then(|| moved.map_or("#REF!".to_owned(), |shape| shape.to_string()));
            };
            if let Some(last) = found.last_sheet {
                let shape = found.shape.map(|shape| shape.to_string()).unwrap_or_default();
                let (a, b) = (new_name(name)?, new_name(last)?);
                let same = a == name.as_ref() && b == last;
                return (!same).then(|| {
                    format!("'{}:{}'!{shape}", a.replace('\'', "''"), b.replace('\'', "''"))
                });
            }
            let track = self.find(name)?;
            let Some(new) = self.name(track) else {
                return Some("#REF!".to_owned());
            };
            let prefix = if new == name.as_ref() {
                found.prefix.to_owned()
            } else {
                format!("{}!", quote_sheet(new))
            };
            Some(match found.shape {
                Some(shape) => match self.shape(track, shape) {
                    Some(shape) => format!("{prefix}{shape}"),
                    None => format!("{prefix}#REF!"),
                },
                None => prefix,
            })
        })
    }

    fn shape(&self, track: usize, shape: Shape) -> Option<Shape> {
        if self.tracks[track].edits.is_empty() {
            return Some(shape);
        }
        let area = self.area(track, shape.into())?;
        let line = |old: Line, at: u32| Line { at, ..old };
        Some(match shape {
            Shape::Cell { row, column } => Shape::Cell {
                row: line(row, area.first.row),
                column: line(column, area.first.column),
            },
            Shape::Area { rows, columns } => Shape::Area {
                rows: [line(rows[0], area.first.row), line(rows[1], area.last.row)],
                columns: [line(columns[0], area.first.column), line(columns[1], area.last.column)],
            },
            Shape::Rows([a, b]) => Shape::Rows([line(a, area.first.row), line(b, area.last.row)]),
            Shape::Columns([a, b]) => {
                Shape::Columns([line(a, area.first.column), line(b, area.last.column)])
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(changes: &[Structure]) -> Layout {
        let mut layout = Layout::new(["Data", "売上", "Last"].map(str::to_owned));
        changes.iter().for_each(|change| layout.apply(change));
        layout
    }

    #[test]
    fn lines_move_references() {
        let rows = |at, count| (0, Axis::Rows, at, count);
        let insert = |(sheet, axis, at, count)| Structure::Insert { sheet, axis, at, count };
        let delete = |(sheet, axis, at, count)| Structure::Delete { sheet, axis, at, count };
        let moved = layout(&[insert(rows(3, 2)), delete(rows(1, 1))]);
        assert_eq!(moved.formula("=A1+A2+A3+$A$1:B4", Some(0)), "=#REF!+A1+A4+$A$1:B5");
        assert_eq!(moved.formula("=Data!A3+売上!A3+A:A", Some(1)), "=Data!A4+売上!A3+A:A");
        assert_eq!(moved.area(0, Area::parse("A1:A1").unwrap()), None);
        assert_eq!(moved.area(0, Area::parse("A:A").unwrap()), Area::parse("A:A"));
        assert_eq!(moved.pos(0, Pos::new(3, 1)), Some(Pos::new(4, 1)));
    }

    #[test]
    fn sheets_move_references() {
        let moved = layout(&[
            Structure::RenameSheet { index: 1, name: "売上 2026".into() },
            Structure::MoveSheet { from: 1, to: 2 },
            Structure::DeleteSheet { index: 0 },
            Structure::AddSheet { index: 0, name: "Data".into() },
        ]);
        assert_eq!(
            moved.formula("=売上!A1+Data!B2+Last!C3+A1", Some(1)),
            "='売上 2026'!A1+#REF!+Last!C3+A1"
        );
        assert_eq!((moved.now(1), moved.now(0), moved.first(0)), (Some(2), None, None));
        assert!(!moved.is_unchanged() && layout(&[]).is_unchanged());
    }
}
