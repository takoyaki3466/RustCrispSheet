//! セルに付けるコメント（Excel の「メモ」）。

use std::collections::BTreeMap;

use crate::address::{Axis, Pos};
use crate::layout::Area;

/// 1つのセルのコメント。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Note {
    pub author: String,
    pub text: String,
    /// Excel の返信つきコメント。見せるだけで、変えられない。
    pub thread: bool,
}

pub type Notes = BTreeMap<Pos, Note>;

fn shift(notes: &mut Notes, place: impl Fn(Pos) -> Option<Pos>) {
    let old = std::mem::take(notes);
    notes.extend(old.into_iter().filter_map(|(at, note)| Some((place(at)?, note))));
}

fn line(at: Pos, axis: Axis) -> u32 {
    match axis {
        Axis::Rows => at.row,
        Axis::Columns => at.column,
    }
}

fn with_line(at: Pos, axis: Axis, line: u32) -> Pos {
    match axis {
        Axis::Rows => Pos::new(line, at.column),
        Axis::Columns => Pos::new(at.row, line),
    }
}

pub(crate) fn insert_lines(notes: &mut Notes, axis: Axis, at: u32, count: u32) {
    shift(notes, |place| {
        let old = line(place, axis);
        let moved = if old >= at { old.saturating_add(count) } else { old };
        Some(with_line(place, axis, moved)).filter(|place| place.is_valid())
    });
}

pub(crate) fn delete_lines(notes: &mut Notes, axis: Axis, at: u32, count: u32) {
    let end = at.saturating_add(count);
    shift(notes, |place| match line(place, axis) {
        old if old < at => Some(place),
        old if old < end => None,
        old => Some(with_line(place, axis, old - count)),
    });
}

/// 並べ替えに合わせて、行ごと動かす。`source` は、並べた後の行から元の行を引く。
/// 返信つきのコメントは動かせないので、範囲の中に1つでもあれば、どれも動かさない。
pub(crate) fn permute(notes: &mut Notes, area: Area, source: impl Fn(u32) -> u32) {
    let inside: Vec<Pos> = notes.keys().copied().filter(|at| area.contains(*at)).collect();
    if inside.is_empty() || inside.iter().any(|at| notes[at].thread) {
        return;
    }
    let old: Notes = inside.iter().filter_map(|at| Some((*at, notes.remove(at)?))).collect();
    for row in area.first.row..=area.last.row {
        let from = source(row);
        let range = Pos::new(from, area.first.column)..=Pos::new(from, area.last.column);
        for (at, note) in old.range(range) {
            notes.insert(Pos::new(row, at.column), note.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(places: &[&str]) -> Notes {
        let note = |text: &str| Note { text: text.to_owned(), ..Note::default() };
        places.iter().map(|at| (Pos::parse(at).unwrap(), note(at))).collect()
    }

    fn shown(notes: &Notes) -> Vec<String> {
        notes.iter().map(|(at, note)| format!("{at}={}", note.text)).collect()
    }

    #[test]
    fn notes_follow_rows_and_columns() {
        let mut all = notes(&["A1", "B3", "C5"]);
        insert_lines(&mut all, Axis::Rows, 3, 2);
        assert_eq!(shown(&all), ["A1=A1", "B5=B3", "C7=C5"]);
        delete_lines(&mut all, Axis::Columns, 2, 1);
        assert_eq!(shown(&all), ["A1=A1", "B7=C5"]);
        insert_lines(&mut all, Axis::Rows, 1, crate::address::MAX_ROWS - 1);
        assert_eq!(shown(&all), [format!("A{}=A1", crate::address::MAX_ROWS)]);
    }

    #[test]
    fn sorting_moves_notes_unless_a_thread_is_inside() {
        let area = Area::parse("A2:B4").unwrap();
        let mut all = notes(&["A1", "A2", "B4", "C3"]);
        permute(&mut all, area, |row| 6 - row);
        assert_eq!(shown(&all), ["A1=A1", "B2=B4", "C3=C3", "A4=A2"]);
        all.get_mut(&Pos::new(2, 2)).unwrap().thread = true;
        let before = all.clone();
        permute(&mut all, area, |row| 6 - row);
        assert_eq!(all, before);
    }
}
