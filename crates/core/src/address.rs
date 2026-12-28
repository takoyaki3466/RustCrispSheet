//! セルの番地。行と列は、画面と同じく1から数える。

use std::fmt;

pub const MAX_ROWS: u32 = 1_048_576;
pub const MAX_COLUMNS: u32 = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pos {
    pub row: u32,
    pub column: u32,
}

impl Pos {
    pub const fn new(row: u32, column: u32) -> Self {
        Self { row, column }
    }

    pub fn is_valid(self) -> bool {
        (1..=MAX_ROWS).contains(&self.row) && (1..=MAX_COLUMNS).contains(&self.column)
    }

    /// 「B3」の形を読む。
    pub fn parse(text: &str) -> Option<Self> {
        let split = text.find(|c: char| c.is_ascii_digit())?;
        let (letters, digits) = text.split_at(split);
        if letters.is_empty() || letters.len() > 3 || digits.starts_with('0') {
            return None;
        }
        let column = letters.bytes().try_fold(0u32, |sum, b| {
            b.is_ascii_alphabetic().then(|| sum * 26 + u32::from(b.to_ascii_uppercase() - b'A') + 1)
        })?;
        let row = digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse().ok())??;
        Some(Self { row, column }).filter(|pos| pos.is_valid())
    }
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", column_name(self.column), self.row)
    }
}

pub fn column_name(mut column: u32) -> String {
    let mut letters = Vec::new();
    while column > 0 {
        column -= 1;
        letters.push(char::from(b'A' + (column % 26) as u8));
        column /= 26;
    }
    letters.iter().rev().collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Rows,
    Columns,
}

impl Axis {
    pub fn limit(self) -> u32 {
        match self {
            Axis::Rows => MAX_ROWS,
            Axis::Columns => MAX_COLUMNS,
        }
    }

    pub(crate) fn of(self, pos: Pos) -> u32 {
        match self {
            Axis::Rows => pos.row,
            Axis::Columns => pos.column,
        }
    }

    /// `at` に `count` 本を挿入した後の場所。
    pub(crate) fn after_insert(self, pos: Pos, at: u32, count: u32) -> Pos {
        if self.of(pos) < at { pos } else { self.moved(pos, i64::from(count)) }
    }

    /// `at` から `count` 本を消した後の場所。消えるものは `None`。
    pub(crate) fn after_delete(self, pos: Pos, at: u32, count: u32) -> Option<Pos> {
        let line = self.of(pos);
        if line < at {
            Some(pos)
        } else if line < at + count {
            None
        } else {
            Some(self.moved(pos, -i64::from(count)))
        }
    }

    fn moved(self, pos: Pos, by: i64) -> Pos {
        let shift = |line: u32| (i64::from(line) + by) as u32;
        match self {
            Axis::Rows => Pos { row: shift(pos.row), ..pos },
            Axis::Columns => Pos { column: shift(pos.column), ..pos },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for (name, row, column) in
            [("A1", 1, 1), ("Z9", 9, 26), ("AA10", 10, 27), ("XFD1048576", MAX_ROWS, MAX_COLUMNS)]
        {
            assert_eq!(Pos::parse(name), Some(Pos::new(row, column)));
            assert_eq!(Pos::new(row, column).to_string(), name);
        }
        for bad in ["", "A", "1", "A0", "XFE1", "A1048577", "A1B", "あ1", "ABCD1"] {
            assert_eq!(Pos::parse(bad), None, "{bad}");
        }
    }
}
