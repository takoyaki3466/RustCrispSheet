//! 「元に戻す」の記録。ブックごとに1つ持ち、ほかのブックとは混ざらない（P5）。

use std::sync::Arc;

use crate::address::{Axis, Pos};
use crate::book::Cell;
use crate::extras::ExtrasEdit;
use crate::extras::Unfit;
use crate::input::ColumnKind;
use crate::layout::Structure;
use crate::load::Name;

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
        /// 列と、変える前の型。
        before: Vec<(u32, ColumnKind)>,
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
    Names {
        before: Arc<Vec<Name>>,
        after: Arc<Vec<Name>>,
    },
    Extras(ExtrasEdit),
}

impl Edit {
    /// 行・列・シートの構造を変えるなら、その内容。
    pub fn structure(&self) -> Option<Structure> {
        Some(match self {
            Edit::Cells { .. } | Edit::Kind { .. } | Edit::Names { .. } | Edit::Extras(_) => {
                return None;
            }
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

    /// この変更を元に戻したときの構造の変更。
    pub fn inverse_structure(&self) -> Option<Structure> {
        Some(match self {
            Edit::Cells { .. } | Edit::Kind { .. } | Edit::Names { .. } | Edit::Extras(_) => {
                return None;
            }
            Edit::Insert { sheet, axis, at, count, .. } => {
                Structure::Delete { sheet: *sheet, axis: *axis, at: *at, count: *count }
            }
            Edit::Delete { sheet, axis, at, count, .. } => {
                Structure::Insert { sheet: *sheet, axis: *axis, at: *at, count: *count }
            }
            Edit::AddSheet { index, .. } => Structure::DeleteSheet { index: *index },
            Edit::DeleteSheet { index, saved, .. } => {
                Structure::AddSheet { index: *index, name: saved.name.clone() }
            }
            Edit::RenameSheet { index, before, .. } => {
                Structure::RenameSheet { index: *index, name: before.clone() }
            }
            Edit::MoveSheet { from, to } => Structure::MoveSheet { from: *to, to: *from },
        })
    }
}

/// 利用者の1回の操作。
#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub label: &'static str,
    pub edits: Vec<Edit>,
    pub before_revision: u64,
    pub after_revision: u64,
    /// 前の操作の分も一緒に高さを合わせた行。元に戻したら、測り直す。
    pub refit: Unfit,
}

impl Step {
    pub fn new(label: &'static str, edits: Vec<Edit>) -> Self {
        Self { label, edits, before_revision: 0, after_revision: 0, refit: Unfit::new() }
    }
}

#[derive(Debug, Default)]
pub(crate) struct History {
    done: Vec<Step>,
    undone: Vec<Step>,
    revision: u64,
    next_revision: u64,
}

const LIMIT: usize = 1_000;

impl History {
    pub fn push(&mut self, mut step: Step) {
        self.undone.clear();
        self.next_revision += 1;
        step.before_revision = self.revision;
        step.after_revision = self.next_revision;
        self.revision = step.after_revision;
        self.done.push(step);
        if self.done.len() > LIMIT {
            self.done.remove(0);
        }
    }

    /// 最後の2つの操作を、1回で元に戻せるようにまとめる。名前は後のものにする。
    pub fn join_last(&mut self) {
        if self.done.len() < 2 {
            return;
        }
        let Some(last) = self.done.pop() else { return };
        if let Some(step) = self.done.last_mut() {
            step.label = last.label;
            step.edits.extend(last.edits);
            step.after_revision = last.after_revision;
            step.refit.extend(last.refit);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.done.is_empty() && self.undone.is_empty()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn next_revision(&self) -> u64 {
        self.next_revision
    }

    /// まだ何も変えていないブックの版番号を、`revision` の次から始める。
    pub fn start_after(&mut self, revision: u64) {
        debug_assert!(self.is_empty());
        self.next_revision = revision + 1;
        self.revision = self.next_revision;
    }

    pub fn take_undo(&mut self) -> Option<Step> {
        self.done.pop()
    }

    pub fn take_redo(&mut self) -> Option<Step> {
        self.undone.pop()
    }

    pub fn put_undone(&mut self, step: Step) {
        self.revision = step.before_revision;
        self.undone.push(step);
    }

    pub fn put_done(&mut self, step: Step) {
        self.revision = step.after_revision;
        self.done.push(step);
    }

    pub fn undo_label(&self) -> Option<&'static str> {
        self.done.last().map(|step| step.label)
    }

    pub fn redo_label(&self) -> Option<&'static str> {
        self.undone.last().map(|step| step.label)
    }

    pub fn last_mut(&mut self) -> Option<&mut Step> {
        self.done.last_mut()
    }
}
