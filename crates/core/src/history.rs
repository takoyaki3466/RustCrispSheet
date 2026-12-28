//! 「元に戻す」の記録。ブックごとに1つ持ち、ほかのブックとは混ざらない（P5）。

use std::sync::Arc;

use crate::address::{Axis, Pos};
use crate::book::Cell;
use crate::input::ColumnKind;
use crate::layout::Structure;

#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub at: Pos,
    pub before: Cell,
    pub after: Cell,
}

/// ある場所にあった数式。
#[derive(Clone, Debug)]
pub(crate) struct Formula {
    pub sheet: usize,
    pub at: Pos,
    pub text: String,
}

#[derive(Clone, Debug)]
pub(crate) struct SavedSheet {
    pub name: String,
    pub cells: Vec<(Pos, Cell)>,
    pub kinds: Vec<(u32, ColumnKind)>,
}

/// 1回の変更。前にも後ろにもたどれるだけの内容を持つ。
/// `formulas` は、逆の操作だけでは元の形に戻らない数式の、変更前の姿。
#[derive(Clone, Debug)]
pub(crate) enum Edit {
    Cells {
        sheet: usize,
        changes: Vec<Change>,
    },
    Insert {
        sheet: usize,
        axis: Axis,
        at: u32,
        count: u32,
        kinds: Vec<(u32, ColumnKind)>,
        formulas: Vec<Formula>,
    },
    Delete {
        sheet: usize,
        axis: Axis,
        at: u32,
        count: u32,
        cells: Vec<(Pos, Cell)>,
        kinds: Vec<(u32, ColumnKind)>,
        formulas: Vec<Formula>,
    },
    Kind {
        sheet: usize,
        column: u32,
        before: ColumnKind,
        after: ColumnKind,
    },
    AddSheet {
        index: usize,
        name: String,
    },
    DeleteSheet {
        index: usize,
        saved: Arc<SavedSheet>,
        formulas: Vec<Formula>,
    },
    RenameSheet {
        index: usize,
        before: String,
        after: String,
    },
    MoveSheet {
        from: usize,
        to: usize,
    },
}

impl Edit {
    /// 行・列・シートの構造を変えるなら、その内容。
    pub fn structure(&self) -> Option<Structure> {
        Some(match self {
            Edit::Cells { .. } | Edit::Kind { .. } => return None,
            Edit::Insert { sheet, axis, at, count, .. } => {
                Structure::Insert { sheet: *sheet, axis: *axis, at: *at, count: *count }
            }
            Edit::Delete { sheet, axis, at, count, .. } => {
                Structure::Delete { sheet: *sheet, axis: *axis, at: *at, count: *count }
            }
            Edit::AddSheet { index, name } => {
                Structure::AddSheet { index: *index, name: name.clone() }
            }
            Edit::DeleteSheet { index, .. } => Structure::DeleteSheet { index: *index },
            Edit::RenameSheet { index, after, .. } => {
                Structure::RenameSheet { index: *index, name: after.clone() }
            }
            Edit::MoveSheet { from, to } => Structure::MoveSheet { from: *from, to: *to },
        })
    }
}

/// 利用者の1回の操作。
#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub label: &'static str,
    pub edits: Vec<Edit>,
}

#[derive(Debug, Default)]
pub(crate) struct History {
    done: Vec<Step>,
    undone: Vec<Step>,
}

const LIMIT: usize = 1_000;

impl History {
    pub fn push(&mut self, step: Step) {
        self.undone.clear();
        self.done.push(step);
        if self.done.len() > LIMIT {
            self.done.remove(0);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.done.is_empty() && self.undone.is_empty()
    }

    pub fn take_undo(&mut self) -> Option<Step> {
        self.done.pop()
    }

    pub fn take_redo(&mut self) -> Option<Step> {
        self.undone.pop()
    }

    pub fn put_undone(&mut self, step: Step) {
        self.undone.push(step);
    }

    pub fn put_done(&mut self, step: Step) {
        self.done.push(step);
    }

    pub fn undo_label(&self) -> Option<&'static str> {
        self.done.last().map(|step| step.label)
    }

    pub fn redo_label(&self) -> Option<&'static str> {
        self.undone.last().map(|step| step.label)
    }
}
