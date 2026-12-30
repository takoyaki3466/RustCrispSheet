//! 保存してからの変更の追跡（N5）。変えたセルの、保存したときの内容だけを覚える。

use std::collections::{HashMap, HashSet};

use crate::address::{Axis, Pos};
use crate::book::{Book, Cell};
use crate::history::{Change as CellChange, Edit};
use crate::layout::{Layout, Structure};
use crate::value::Content;

/// 保存してから変わったセル1つ。
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// 今のシートの名前。
    pub sheet: String,
    /// 今の場所。消した行・列・シートのセルは、消す直前の場所。
    pub at: Pos,
    /// セルごと消したか。
    pub gone: bool,
    /// 前に保存したときの内容。
    pub before: Cell,
    pub after: Cell,
    /// 最後に変えた操作の名前。
    pub label: &'static str,
}

#[derive(Clone, Debug)]
struct Entry {
    before: Cell,
    /// 構造変更で `before` の数式の参照が追従した後の文字列（数式以外は `None`）。
    baseline_formula: Option<String>,
    label: &'static str,
}

impl Entry {
    fn new(before: Cell, label: &'static str) -> Self {
        Self { before, baseline_formula: None, label }
    }

    fn matches(&self, after: &Cell) -> bool {
        match (&self.baseline_formula, &after.content) {
            (Some(formula), Content::Formula(after_text)) => {
                formula == after_text && self.before.format == after.format
            }
            (Some(_), _) => false,
            (None, _) => self.before == *after,
        }
    }
}

#[derive(Clone, Debug)]
struct GoneCell {
    id: u64,
    sheet: usize,
    at: Pos,
    before: Cell,
    label: &'static str,
}

#[derive(Clone, Debug, Default)]
struct SheetTrack {
    /// シートごと削除された場合の、消す直前の名前。
    deleted_name: Option<String>,
    /// 生きているセルのうち、保存時の内容から変更された（可能性がある）セル。
    cells: HashMap<Pos, Entry>,
}

#[derive(Clone, Debug)]
struct DeletedSnapshot {
    sheet: usize,
    at: Pos,
    prior_live: Option<Entry>,
    gone_id: Option<u64>,
}

#[derive(Clone, Debug)]
struct BaselineUndo {
    sheet: usize,
    at: Pos,
    previous: Option<String>,
}

#[derive(Clone, Debug)]
struct StructureStep {
    from_rev: u64,
    to_rev: u64,
    structure: Structure,
    deleted_cells: Vec<DeletedSnapshot>,
    deleted_sheet: Option<usize>,
    baseline_undos: Vec<BaselineUndo>,
}

struct StructureArgs<'a> {
    structure: Structure,
    label: &'static str,
    from_rev: u64,
    to_rev: u64,
    sheet_names_before: &'a [String],
    deleted_cells_in_book: &'a [(Pos, Cell)],
    deleted_sheet_name: Option<String>,
    restored_cells: &'a [(Pos, Cell)],
    restored_formulas: &'a [(usize, Pos, Cell)],
}

#[derive(Clone, Debug)]
struct PendingCells {
    sheet_id: usize,
    previous: Vec<(Pos, Option<Entry>)>,
}

#[derive(Clone, Debug)]
struct PendingBatch {
    base_revision: u64,
    last_apply_failed: bool,
    steps: Vec<PendingCells>,
}

/// `redo` で `apply` する前に集めた追跡用の補足。
#[derive(Debug, Default)]
pub(crate) struct ApplyNote {
    pub before_cells: Vec<(Pos, Cell)>,
    pub sheet_names_before: Vec<String>,
    pub deleted_sheet_name: Option<String>,
}

/// `undo` で `revert` する前後に集めた追跡用の補足。
#[derive(Debug, Default)]
pub(crate) struct RevertNote {
    pub before_cells: Vec<(Pos, Cell)>,
    pub sheet_names_before: Vec<String>,
    pub deleted_sheet_name: Option<String>,
    pub restored_formulas: Vec<(usize, Pos, Cell)>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Tracker {
    /// 今のシートの並び。各要素は `sheets` の番号。
    order: Vec<usize>,
    /// 登場したシートごとの記録（削除したシートも含む）。
    sheets: Vec<SheetTrack>,
    structures: Vec<StructureStep>,
    gone: Vec<GoneCell>,
    next_gone_id: u64,
    pending: Option<PendingBatch>,
}

impl Tracker {
    pub fn new(sheet_count: usize) -> Self {
        Self {
            order: (0..sheet_count).collect(),
            sheets: vec![SheetTrack::default(); sheet_count],
            structures: Vec::new(),
            gone: Vec::new(),
            next_gone_id: 0,
            pending: None,
        }
    }

    pub fn reset(&mut self, sheet_count: usize) {
        *self = Self::new(sheet_count);
    }

    pub fn needs_before(&self, sheet: usize, at: Pos) -> bool {
        self.order
            .get(sheet)
            .and_then(|&id| self.sheets.get(id))
            .is_none_or(|track| !track.cells.contains_key(&at))
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn pending_base_revision(&self) -> u64 {
        self.pending.as_ref().map_or(0, |pending| pending.base_revision)
    }

    pub fn begin_pending(&mut self, base_revision: u64) {
        if self.pending.is_none() {
            self.pending =
                Some(PendingBatch { base_revision, last_apply_failed: false, steps: Vec::new() });
        }
    }

    pub fn mark_apply_failed(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.last_apply_failed = true;
        }
    }

    pub fn take_apply_failed(&mut self) -> bool {
        let Some(pending) = &mut self.pending else { return false };
        let failed = pending.last_apply_failed;
        pending.last_apply_failed = false;
        if failed && pending.steps.is_empty() {
            self.pending = None;
        }
        failed
    }

    pub fn apply_cells_pending(&mut self, sheet: usize, changes: &[CellChange]) {
        let Some(&sheet_id) = self.order.get(sheet) else { return };
        let Some(track) = self.sheets.get_mut(sheet_id) else { return };
        let mut previous = Vec::with_capacity(changes.len());
        for change in changes {
            previous.push((change.at, track.cells.get(&change.at).cloned()));
            let entry = track
                .cells
                .entry(change.at)
                .or_insert_with(|| Entry::new(change.before.clone(), ""));
            entry.label = "";
        }
        if let Some(pending) = &mut self.pending {
            pending.steps.push(PendingCells { sheet_id, previous });
        }
    }

    pub fn rollback_last_pending(&mut self) {
        let Some(pending) = &mut self.pending else { return };
        if let Some(step) = pending.steps.pop()
            && let Some(track) = self.sheets.get_mut(step.sheet_id)
        {
            for (at, prev) in step.previous.into_iter().rev() {
                match prev {
                    Some(entry) => {
                        track.cells.insert(at, entry);
                    }
                    None => {
                        track.cells.remove(&at);
                    }
                }
            }
        }
        if pending.steps.is_empty() && !pending.last_apply_failed {
            self.pending = None;
        }
    }

    pub fn commit_pending(&mut self, label: &'static str) {
        let Some(pending) = self.pending.take() else { return };
        for step in pending.steps {
            let Some(track) = self.sheets.get_mut(step.sheet_id) else { continue };
            for (at, _) in step.previous {
                if let Some(entry) = track.cells.get_mut(&at) {
                    entry.label = label;
                }
            }
        }
    }

    /// 新規の操作（`Book::perform`）を記録する。
    pub fn record_perform(
        &mut self,
        edit: &Edit,
        label: &'static str,
        from_rev: u64,
        to_rev: u64,
        sheet_names_before: &[String],
        deleted_sheet_name: Option<String>,
    ) {
        match edit {
            Edit::Cells { sheet, changes } => {
                let Some(&sheet_id) = self.order.get(*sheet) else { return };
                let Some(track) = self.sheets.get_mut(sheet_id) else { return };
                for change in changes {
                    let entry = track
                        .cells
                        .entry(change.at)
                        .or_insert_with(|| Entry::new(change.before.clone(), label));
                    entry.label = label;
                }
            }
            Edit::Kind { .. } | Edit::Names { .. } | Edit::Extras(_) => {}
            _ => {
                let Some(structure) = edit.structure() else { return };
                let deleted_cells_in_book = match edit {
                    Edit::Delete { cells, .. } => cells.as_slice(),
                    Edit::DeleteSheet { saved, .. } => saved.cells.as_slice(),
                    _ => &[],
                };
                self.record_structure(StructureArgs {
                    structure,
                    label,
                    from_rev,
                    to_rev,
                    sheet_names_before,
                    deleted_cells_in_book,
                    deleted_sheet_name,
                    restored_cells: &[],
                    restored_formulas: &[],
                });
            }
        }
    }

    /// やり直し（`Book::redo`）を記録する。
    pub fn record_apply(
        &mut self,
        edit: &Edit,
        label: &'static str,
        from_rev: u64,
        to_rev: u64,
        note: ApplyNote,
    ) {
        match edit {
            Edit::Cells { sheet, changes } => {
                self.record_cells_with_note(*sheet, changes, note.before_cells, label);
            }
            Edit::Kind { .. } | Edit::Names { .. } | Edit::Extras(_) => {}
            _ => {
                let Some(structure) = edit.structure() else { return };
                let deleted_cells_in_book = match edit {
                    Edit::Delete { cells, .. } => cells.as_slice(),
                    Edit::DeleteSheet { saved, .. } => saved.cells.as_slice(),
                    _ => &[],
                };
                self.record_structure(StructureArgs {
                    structure,
                    label,
                    from_rev,
                    to_rev,
                    sheet_names_before: &note.sheet_names_before,
                    deleted_cells_in_book,
                    deleted_sheet_name: note.deleted_sheet_name,
                    restored_cells: &[],
                    restored_formulas: &[],
                });
            }
        }
    }

    /// 元に戻す（`Book::undo`）を記録する。
    pub fn record_revert(
        &mut self,
        edit: &Edit,
        label: &'static str,
        from_rev: u64,
        to_rev: u64,
        note: RevertNote,
    ) {
        match edit {
            Edit::Cells { sheet, changes } => {
                self.record_cells_with_note(*sheet, changes, note.before_cells, label);
            }
            Edit::Kind { .. } | Edit::Names { .. } | Edit::Extras(_) => {}
            _ => {
                let Some(structure) = edit.inverse_structure() else { return };
                let restored_cells = match edit {
                    Edit::Delete { cells, .. } => cells.as_slice(),
                    Edit::DeleteSheet { saved, .. } => saved.cells.as_slice(),
                    _ => &[],
                };
                self.record_structure(StructureArgs {
                    structure,
                    label,
                    from_rev,
                    to_rev,
                    sheet_names_before: &note.sheet_names_before,
                    deleted_cells_in_book: &[],
                    deleted_sheet_name: note.deleted_sheet_name,
                    restored_cells,
                    restored_formulas: &note.restored_formulas,
                });
            }
        }
    }

    fn record_cells_with_note(
        &mut self,
        sheet: usize,
        changes: &[CellChange],
        before_cells: Vec<(Pos, Cell)>,
        label: &'static str,
    ) {
        let Some(&sheet_id) = self.order.get(sheet) else { return };
        let Some(track) = self.sheets.get_mut(sheet_id) else { return };
        for (at, before) in before_cells {
            track.cells.entry(at).or_insert_with(|| Entry::new(before, label));
        }
        for change in changes {
            if let Some(entry) = track.cells.get_mut(&change.at) {
                entry.label = label;
            }
        }
    }

    fn record_cell(&mut self, sheet: usize, at: Pos, before: Cell, label: &'static str) {
        let Some(&sheet_id) = self.order.get(sheet) else { return };
        let Some(track) = self.sheets.get_mut(sheet_id) else { return };
        let entry = track.cells.entry(at).or_insert_with(|| Entry::new(before, label));
        entry.label = label;
    }

    fn is_cancelling(&self, from_rev: u64, to_rev: u64) -> bool {
        self.structures
            .last()
            .is_some_and(|last| last.from_rev == to_rev && last.to_rev == from_rev)
    }

    fn record_structure(&mut self, args: StructureArgs<'_>) {
        if self.is_cancelling(args.from_rev, args.to_rev) {
            self.cancel_last_structure(args.label);
            return;
        }
        let StructureArgs {
            structure,
            label,
            from_rev,
            to_rev,
            sheet_names_before,
            deleted_cells_in_book,
            deleted_sheet_name,
            restored_cells,
            restored_formulas,
        } = args;

        let mut deleted_cells = Vec::new();
        let mut deleted_sheet = None;

        match &structure {
            Structure::Insert { sheet, axis, at, count } => {
                if let Some(&sheet_id) = self.order.get(*sheet) {
                    self.shift_insert(sheet_id, *axis, *at, *count);
                    if let Some(track) = self.sheets.get_mut(sheet_id) {
                        for (pos, _) in restored_cells {
                            let entry = track
                                .cells
                                .entry(*pos)
                                .or_insert_with(|| Entry::new(Cell::default(), label));
                            entry.label = label;
                        }
                    }
                }
            }
            Structure::Delete { sheet, axis, at, count } => {
                if let Some(&sheet_id) = self.order.get(*sheet) {
                    let old_cells = self
                        .sheets
                        .get_mut(sheet_id)
                        .map_or_else(HashMap::new, |track| std::mem::take(&mut track.cells));
                    let mut kept = HashMap::new();
                    let mut seen = HashSet::new();
                    for (pos, entry) in old_cells {
                        match axis.after_delete(pos, *at, *count) {
                            Some(moved) => {
                                kept.insert(moved, entry);
                            }
                            None => {
                                seen.insert(pos);
                                let gone_id = (entry.before != Cell::default()).then(|| {
                                    self.push_gone(sheet_id, pos, entry.before.clone(), label)
                                });
                                deleted_cells.push(DeletedSnapshot {
                                    sheet: sheet_id,
                                    at: pos,
                                    prior_live: Some(entry),
                                    gone_id,
                                });
                            }
                        }
                    }
                    if let Some(track) = self.sheets.get_mut(sheet_id) {
                        track.cells = kept;
                    }
                    for (pos, cell) in deleted_cells_in_book {
                        if !seen.contains(pos) && *cell != Cell::default() {
                            let gone_id = Some(self.push_gone(sheet_id, *pos, cell.clone(), label));
                            deleted_cells.push(DeletedSnapshot {
                                sheet: sheet_id,
                                at: *pos,
                                prior_live: None,
                                gone_id,
                            });
                        }
                    }
                }
            }
            Structure::AddSheet { index, .. } => {
                let sheet_id = self.sheets.len();
                let mut track = SheetTrack::default();
                for (pos, _) in restored_cells {
                    track.cells.insert(*pos, Entry::new(Cell::default(), label));
                }
                self.sheets.push(track);
                let pos = (*index).min(self.order.len());
                self.order.insert(pos, sheet_id);
            }
            Structure::DeleteSheet { index } => {
                if *index < self.order.len() {
                    let sheet_id = self.order.remove(*index);
                    deleted_sheet = Some(sheet_id);
                    let old_cells =
                        self.sheets.get_mut(sheet_id).map_or_else(HashMap::new, |track| {
                            track.deleted_name = deleted_sheet_name;
                            std::mem::take(&mut track.cells)
                        });
                    let mut seen = HashSet::new();
                    for (pos, entry) in old_cells {
                        seen.insert(pos);
                        let gone_id = (entry.before != Cell::default())
                            .then(|| self.push_gone(sheet_id, pos, entry.before.clone(), label));
                        deleted_cells.push(DeletedSnapshot {
                            sheet: sheet_id,
                            at: pos,
                            prior_live: Some(entry),
                            gone_id,
                        });
                    }
                    for (pos, cell) in deleted_cells_in_book {
                        if !seen.contains(pos) && *cell != Cell::default() {
                            let gone_id = Some(self.push_gone(sheet_id, *pos, cell.clone(), label));
                            deleted_cells.push(DeletedSnapshot {
                                sheet: sheet_id,
                                at: *pos,
                                prior_live: None,
                                gone_id,
                            });
                        }
                    }
                }
            }
            Structure::RenameSheet { .. } => {}
            Structure::MoveSheet { from, to } => {
                if *from < self.order.len() {
                    let sheet_id = self.order.remove(*from);
                    let pos = (*to).min(self.order.len());
                    self.order.insert(pos, sheet_id);
                }
            }
        }

        // 追跡中の数式の基準文字列を、構造変更による参照の書き換えへ追従させる。
        let baseline_undos = self.shift_formula_baselines(sheet_names_before, &structure);

        self.structures.push(StructureStep {
            from_rev,
            to_rev,
            structure,
            deleted_cells,
            deleted_sheet,
            baseline_undos,
        });

        for (sheet, at, before) in restored_formulas {
            self.record_cell(*sheet, *at, before.clone(), label);
        }
    }

    fn shift_formula_baselines(
        &mut self,
        sheet_names_before: &[String],
        structure: &Structure,
    ) -> Vec<BaselineUndo> {
        if sheet_names_before.is_empty()
            || matches!(structure, Structure::AddSheet { .. } | Structure::MoveSheet { .. })
        {
            return Vec::new();
        }
        let mut layout = Layout::new(sheet_names_before.iter().cloned());
        layout.apply(structure);
        let mut undos = Vec::new();
        for (now_idx, &sheet_id) in self.order.iter().enumerate() {
            let Some(first_idx) = layout.first(now_idx) else { continue };
            let Some(track) = self.sheets.get_mut(sheet_id) else { continue };
            for (&at, entry) in &mut track.cells {
                let Content::Formula(orig) = &entry.before.content else { continue };
                let current = entry.baseline_formula.as_deref().unwrap_or(orig.as_str());
                let next = layout.formula(current, Some(first_idx));
                if next != current {
                    undos.push(BaselineUndo {
                        sheet: sheet_id,
                        at,
                        previous: entry.baseline_formula.replace(next),
                    });
                }
            }
        }
        undos
    }

    fn cancel_last_structure(&mut self, label: &'static str) {
        let Some(undone) = self.structures.pop() else { return };
        for undo in undone.baseline_undos {
            if let Some(track) = self.sheets.get_mut(undo.sheet)
                && let Some(entry) = track.cells.get_mut(&undo.at)
            {
                entry.baseline_formula = undo.previous;
            }
        }
        match undone.structure {
            Structure::Insert { sheet, axis, at, count } => {
                if let Some(&sheet_id) = self.order.get(sheet) {
                    self.shift_delete_drop(sheet_id, axis, at, count);
                }
            }
            Structure::Delete { sheet, axis, at, count } => {
                if let Some(&sheet_id) = self.order.get(sheet) {
                    self.shift_insert(sheet_id, axis, at, count);
                }
                self.restore_deleted(undone.deleted_cells, label);
            }
            Structure::AddSheet { index, .. } => {
                if index < self.order.len() {
                    let sheet_id = self.order.remove(index);
                    if let Some(track) = self.sheets.get_mut(sheet_id) {
                        track.cells.clear();
                    }
                }
            }
            Structure::DeleteSheet { index } => {
                if let Some(sheet_id) = undone.deleted_sheet {
                    let pos = index.min(self.order.len());
                    self.order.insert(pos, sheet_id);
                    if let Some(track) = self.sheets.get_mut(sheet_id) {
                        track.deleted_name = None;
                    }
                }
                self.restore_deleted(undone.deleted_cells, label);
            }
            Structure::RenameSheet { .. } => {}
            Structure::MoveSheet { from, to } => {
                if to < self.order.len() {
                    let sheet_id = self.order.remove(to);
                    let pos = from.min(self.order.len());
                    self.order.insert(pos, sheet_id);
                }
            }
        }
    }

    fn push_gone(&mut self, sheet: usize, at: Pos, before: Cell, label: &'static str) -> u64 {
        let id = self.next_gone_id;
        self.next_gone_id += 1;
        self.gone.push(GoneCell { id, sheet, at, before, label });
        id
    }

    fn restore_deleted(&mut self, deleted_cells: Vec<DeletedSnapshot>, label: &'static str) {
        let remove_ids: HashSet<u64> =
            deleted_cells.iter().filter_map(|snap| snap.gone_id).collect();
        if !remove_ids.is_empty() {
            self.gone.retain(|item| !remove_ids.contains(&item.id));
        }
        for snap in deleted_cells {
            if let Some(mut entry) = snap.prior_live
                && let Some(track) = self.sheets.get_mut(snap.sheet)
            {
                entry.label = label;
                track.cells.insert(snap.at, entry);
            }
        }
    }

    fn shift_insert(&mut self, sheet_id: usize, axis: Axis, at: u32, count: u32) {
        let Some(track) = self.sheets.get_mut(sheet_id) else { return };
        let old = std::mem::take(&mut track.cells);
        track.cells = old
            .into_iter()
            .filter_map(|(pos, entry)| {
                let moved = axis.after_insert(pos, at, count);
                moved.is_valid().then_some((moved, entry))
            })
            .collect();
    }

    fn shift_delete_drop(&mut self, sheet_id: usize, axis: Axis, at: u32, count: u32) {
        let Some(track) = self.sheets.get_mut(sheet_id) else { return };
        let old = std::mem::take(&mut track.cells);
        track.cells = old
            .into_iter()
            .filter_map(|(pos, entry)| Some((axis.after_delete(pos, at, count)?, entry)))
            .collect();
    }
}

impl Book {
    /// 保存してから本当に変わったセル。前と後が同じなら出さない。シートの順・行・列の順。
    pub fn changes(&self) -> Vec<Change> {
        let mut gone_by_sheet: HashMap<usize, Vec<&GoneCell>> = HashMap::new();
        for item in &self.tracker.gone {
            gone_by_sheet.entry(item.sheet).or_default().push(item);
        }

        let mut result = Vec::new();
        for (now_index, &sheet_id) in self.tracker.order.iter().enumerate() {
            let Some(sheet_data) = self.sheets.get(now_index) else { continue };
            let name = &sheet_data.name;
            let mut items: Vec<(Pos, bool, u64, Change)> = Vec::new();

            if let Some(track) = self.tracker.sheets.get(sheet_id) {
                for (&at, entry) in &track.cells {
                    let after = self.cell(now_index, at);
                    if !entry.matches(&after) {
                        items.push((
                            at,
                            false,
                            u64::MAX,
                            Change {
                                sheet: name.clone(),
                                at,
                                gone: false,
                                before: entry.before.clone(),
                                after,
                                label: entry.label,
                            },
                        ));
                    }
                }
            }
            if let Some(gone) = gone_by_sheet.remove(&sheet_id) {
                for item in gone {
                    items.push((
                        item.at,
                        true,
                        item.id,
                        Change {
                            sheet: name.clone(),
                            at: item.at,
                            gone: true,
                            before: item.before.clone(),
                            after: Cell::default(),
                            label: item.label,
                        },
                    ));
                }
            }
            items.sort_by_key(|(at, gone, id, _)| (*at, !*gone, *id));
            result.extend(items.into_iter().map(|(_, _, _, change)| change));
        }

        let mut deleted_sheets: Vec<(usize, Vec<&GoneCell>)> = gone_by_sheet.into_iter().collect();
        deleted_sheets.sort_by_key(|(sheet_id, gone)| {
            (gone.iter().map(|g| g.id).min().unwrap_or(u64::MAX), *sheet_id)
        });
        for (sheet_id, mut gone) in deleted_sheets {
            let name = self
                .tracker
                .sheets
                .get(sheet_id)
                .and_then(|s| s.deleted_name.as_deref())
                .unwrap_or_default();
            gone.sort_by_key(|item| (item.at, item.id));
            for item in gone {
                result.push(Change {
                    sheet: name.to_owned(),
                    at: item.at,
                    gone: true,
                    before: item.before.clone(),
                    after: Cell::default(),
                    label: item.label,
                });
            }
        }
        result
    }

    /// 保存してからの行・列・シートの構造の変更を、起きた順に返す。
    pub fn structures(&self) -> Vec<Structure> {
        self.tracker.structures.iter().map(|step| step.structure.clone()).collect()
    }

    /// 保存の後に呼び、変更の追跡を今の内容から始め直す。
    pub fn clear_changes(&mut self) {
        self.tracker.reset(self.sheets.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::EditError;
    use crate::find;
    use crate::layout::Area;
    use crate::load::{FormulaInput, SheetInput};
    use crate::sort;
    use crate::style::{Color, StylePatch};
    use crate::value::Value;

    fn at(name: &str) -> Pos {
        Pos::parse(name).unwrap()
    }

    fn area(name: &str) -> Area {
        Area::parse(name).unwrap()
    }

    fn dump(book: &Book) -> Vec<(String, Vec<(Pos, Cell)>)> {
        let mut out = Vec::new();
        for (sheet, name) in book.sheet_names().enumerate() {
            let mut cells = Vec::new();
            book.visit_rows(sheet, |row, used| {
                for item in used {
                    if item.cell != Cell::default() {
                        cells.push((Pos::new(row, item.column), item.cell.clone()));
                    }
                }
                true
            });
            out.push((name.to_owned(), cells));
        }
        out
    }

    fn book_from_dump(saved: &[(String, Vec<(Pos, Cell)>)]) -> Book {
        let inputs: Vec<SheetInput> = saved
            .iter()
            .map(|(name, cells)| {
                let mut input = SheetInput { name: name.clone(), ..SheetInput::default() };
                for (pos, cell) in cells {
                    if let Content::Formula(text) = &cell.content {
                        input.formulas.push(FormulaInput {
                            at: *pos,
                            text: text.clone(),
                            value: Value::Empty,
                            array: false,
                            fixed: None,
                            spread: Vec::new(),
                        });
                        if let Some(format) = &cell.format {
                            input.cells.push((
                                *pos,
                                Cell { content: Content::Empty, format: Some(format.clone()) },
                            ));
                        }
                    } else {
                        input.cells.push((*pos, cell.clone()));
                    }
                }
                input
            })
            .collect();
        Book::load(inputs, Vec::new()).unwrap()
    }

    fn replay(
        saved: &[(String, Vec<(Pos, Cell)>)],
        structures: &[Structure],
        changes: &[Change],
    ) -> Book {
        let mut book = book_from_dump(saved);
        for structure in structures {
            match structure {
                Structure::Insert { sheet, axis, at, count } => {
                    book.insert(*sheet, *axis, *at, *count).unwrap();
                }
                Structure::Delete { sheet, axis, at, count } => {
                    book.delete(*sheet, *axis, *at, *count).unwrap();
                }
                Structure::AddSheet { index, name } => {
                    let added = book.add_sheet().unwrap();
                    if book.sheet_names().nth(added) != Some(name.as_str()) {
                        book.rename_sheet(added, name).unwrap();
                    }
                    if added != *index {
                        book.move_sheet(added, *index).unwrap();
                    }
                }
                Structure::DeleteSheet { index } => {
                    book.delete_sheet(*index).unwrap();
                }
                Structure::RenameSheet { index, name } => {
                    book.rename_sheet(*index, name).unwrap();
                }
                Structure::MoveSheet { from, to } => {
                    book.move_sheet(*from, *to).unwrap();
                }
            }
        }
        let mut per_sheet: HashMap<usize, Vec<(Pos, Cell)>> = HashMap::new();
        for change in changes {
            if change.gone {
                continue;
            }
            let sheet = book.sheet_index(&change.sheet).unwrap();
            per_sheet.entry(sheet).or_default().push((change.at, change.after.clone()));
        }
        for (sheet, cells) in per_sheet {
            book.set_cells(sheet, "復元", cells).unwrap();
        }
        book
    }

    #[test]
    fn type_undo_and_redo() {
        let mut book = Book::new();
        book.type_text(0, at("A1"), "10").unwrap();
        book.clear_changes();
        assert!(book.changes().is_empty());
        assert!(book.structures().is_empty());

        book.type_text(0, at("A1"), "20").unwrap();
        let changes = book.changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].sheet, "Sheet1");
        assert_eq!(changes[0].at, at("A1"));
        assert!(!changes[0].gone);
        assert_eq!(changes[0].before, Cell::from(Content::Number(10.0)));
        assert_eq!(changes[0].after, Cell::from(Content::Number(20.0)));
        assert_eq!(changes[0].label, "入力");

        book.type_text(0, at("A1"), "30").unwrap();
        book.undo().unwrap();
        let changes = book.changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].before, Cell::from(Content::Number(10.0)));
        assert_eq!(changes[0].after, Cell::from(Content::Number(20.0)));
        assert_eq!(changes[0].label, "元に戻す");

        book.undo().unwrap();
        assert!(book.changes().is_empty());

        book.redo().unwrap();
        let changes = book.changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].after, Cell::from(Content::Number(20.0)));
        assert_eq!(changes[0].label, "入力");
    }

    #[test]
    fn track_across_insertions_and_ignore_formula_ref_shifts() {
        let mut book = Book::new();
        book.type_text(0, at("A1"), "1").unwrap();
        book.type_text(0, at("A2"), "2").unwrap();
        book.type_text(0, at("B2"), "=A2*10").unwrap();
        book.clear_changes();

        book.type_text(0, at("A2"), "5").unwrap();
        // 行の挿入で A2 は A3 に、B2 は B3 (=A3*10) にずれるが、B3 は変更に数えない。
        book.insert(0, Axis::Rows, 2, 1).unwrap();
        let changes = book.changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].at, at("A3"));
        assert_eq!(changes[0].before, Cell::from(Content::Number(2.0)));
        assert_eq!(changes[0].after, Cell::from(Content::Number(5.0)));
        assert_eq!(
            book.structures(),
            vec![Structure::Insert { sheet: 0, axis: Axis::Rows, at: 2, count: 1 }]
        );

        // 列の挿入で A3 は B3 へ移動する。
        book.insert(0, Axis::Columns, 1, 1).unwrap();
        let changes = book.changes();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].at, at("B3"));

        // 書式（色）だけの変更は追わない。
        book.apply_style(
            0,
            area("B3"),
            &StylePatch { fill: Some(Some(Color::new(255, 0, 0))), ..Default::default() },
        )
        .unwrap();
        assert_eq!(book.changes().len(), 1);
    }

    #[test]
    fn delete_row_of_changed_and_unchanged_cells() {
        let mut book = Book::new();
        book.type_text(0, at("A1"), "10").unwrap();
        book.type_text(0, at("B1"), "keep").unwrap();
        book.type_text(0, at("A2"), "20").unwrap();
        book.clear_changes();

        book.type_text(0, at("A1"), "99").unwrap();
        book.type_text(0, at("C1"), "new").unwrap();
        book.delete(0, Axis::Rows, 1, 1).unwrap();

        // A1（保存時は 10）と B1（保存時は keep）が gone。保存時に空だった C1 は出ない。
        let changes = book.changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].at, at("A1"));
        assert!(changes[0].gone);
        assert_eq!(changes[0].before, Cell::from(Content::Number(10.0)));
        assert_eq!(changes[0].after, Cell::default());
        assert_eq!(changes[0].label, "行の削除");
        assert_eq!(changes[1].at, at("B1"));
        assert!(changes[1].gone);
        assert_eq!(changes[1].before, Cell::from(Content::Text("keep".into())));

        // 削除を戻すと、B1 は変更なしに戻り、A1 と C1 が生きている変更として戻る。
        book.undo().unwrap();
        assert!(book.structures().is_empty());
        let changes = book.changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].at, at("A1"));
        assert!(!changes[0].gone);
        assert_eq!(changes[0].before, Cell::from(Content::Number(10.0)));
        assert_eq!(changes[0].after, Cell::from(Content::Number(99.0)));
        assert_eq!(changes[1].at, at("C1"));
        assert!(!changes[1].gone);
        assert_eq!(changes[1].before, Cell::default());
        assert_eq!(changes[1].after, Cell::from(Content::Text("new".into())));
    }

    #[test]
    fn sheet_rename_move_and_delete() {
        let mut book = Book::new();
        let s2 = book.add_sheet().unwrap();
        book.type_text(0, at("A1"), "one").unwrap();
        book.type_text(s2, at("B2"), "two").unwrap();
        book.clear_changes();

        book.type_text(0, at("A1"), "ONE").unwrap();
        book.rename_sheet(0, "売上").unwrap();
        book.move_sheet(0, 1).unwrap();
        book.type_text(0, at("B2"), "TWO").unwrap();

        // 並び順は今のシート順（Sheet2 → 売上）。
        let changes = book.changes();
        assert_eq!(changes.len(), 2);
        assert_eq!((changes[0].sheet.as_str(), changes[0].at), ("Sheet2", at("B2")));
        assert_eq!((changes[1].sheet.as_str(), changes[1].at), ("売上", at("A1")));

        // 名前を変えたシートを削除すると、消す直前の名前で gone になる。
        book.delete_sheet(1).unwrap();
        let changes = book.changes();
        assert_eq!(changes.len(), 2);
        assert_eq!((changes[0].sheet.as_str(), changes[0].gone), ("Sheet2", false));
        assert_eq!((changes[1].sheet.as_str(), changes[1].gone), ("売上", true));
        assert_eq!(changes[1].before, Cell::from(Content::Text("one".into())));

        book.undo().unwrap();
        let changes = book.changes();
        assert_eq!(changes.len(), 2);
        assert!(!changes[1].gone);
        assert_eq!(changes[1].sheet, "売上");
    }

    #[test]
    fn undo_past_save_point_and_restore_same_value() {
        let mut book = Book::new();
        book.type_text(0, at("A1"), "1").unwrap();
        book.type_text(0, at("A2"), "2").unwrap();
        book.delete(0, Axis::Rows, 1, 1).unwrap();
        book.type_text(0, at("A1"), "20").unwrap();
        let saved = dump(&book);
        book.clear_changes();

        // 保存より前に2回戻す（値の変更と、行の削除を戻す）。
        book.undo().unwrap();
        book.undo().unwrap();
        let replayed = replay(&saved, &book.structures(), &book.changes());
        assert_eq!(dump(&replayed), dump(&book));
        assert!(book.changes().iter().all(|c| c.label == "元に戻す"));

        // 2回やり直して保存点へ戻ると、変更も構造変更も空になる。
        book.redo().unwrap();
        book.redo().unwrap();
        assert!(book.changes().is_empty());
        assert!(book.structures().is_empty());

        // 別の値に変えてから同じ値に戻すと、変更なし。
        book.type_text(0, at("A1"), "999").unwrap();
        assert_eq!(book.changes().len(), 1);
        book.type_text(0, at("A1"), "20").unwrap();
        assert!(book.changes().is_empty());
    }

    #[test]
    fn sort_and_replace_are_tracked_with_labels() {
        let mut book = Book::new();
        book.type_text(0, at("A1"), "30").unwrap();
        book.type_text(0, at("A2"), "10").unwrap();
        book.type_text(0, at("A3"), "20").unwrap();
        book.type_text(0, at("B1"), "cat").unwrap();
        book.type_text(0, at("B2"), "dog").unwrap();
        book.type_text(0, at("B3"), "cat").unwrap();
        book.clear_changes();

        let keys = [sort::Key { column: 1, order: sort::Order::Ascending }];
        book.sort(0, area("A1:B3"), &keys, sort::Options::default()).unwrap();
        let changes = book.changes();
        assert!(!changes.is_empty());
        assert!(changes.iter().all(|c| c.label == "並べ替え"));

        book.clear_changes();
        let count =
            book.replace_all(find::Scope::Book, "cat", "fox", find::Options::default()).unwrap();
        assert_eq!(count, 2);
        let changes = book.changes();
        assert_eq!(changes.len(), 2);
        assert!(changes.iter().all(|c| c.label == "すべて置換"));

        book.undo().unwrap();
        assert!(book.changes().is_empty());
    }

    #[test]
    fn failed_edits_and_load_leave_no_changes() {
        let mut book = Book::load_rows("Data", 2, {
            let mut done = false;
            move |row| {
                if done {
                    return false;
                }
                done = true;
                row.push(Cell::from(Content::Number(1.0)));
                row.push(Cell::from(Content::Text("x".into())));
                true
            }
        })
        .unwrap();
        assert!(book.changes().is_empty());
        assert!(book.structures().is_empty());

        // 誤った数式を含む set_cells や範囲外の挿入は追跡を汚さない。
        let bad = vec![
            (at("A2"), Cell::from(Content::Number(2.0))),
            (at("B2"), Cell::from(Content::Formula("=1+".into()))),
        ];
        assert!(book.set_cells(0, "貼り付け", bad).is_err());
        assert!(book.changes().is_empty());

        book.type_text(0, Pos::new(crate::address::MAX_ROWS, 1), "end").unwrap();
        book.clear_changes();
        assert_eq!(book.insert(0, Axis::Rows, 1, 1), Err(EditError::OutOfRange));
        assert!(book.changes().is_empty());
        assert!(book.structures().is_empty());
    }

    #[test]
    fn random_operations_replay_to_current_book() {
        for seed in 1u64..=30 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut rand = |limit: u32| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % u64::from(limit)) as u32
            };

            let mut book = Book::new();
            book.add_sheet().unwrap();
            let mut seq = 0u32;

            let run_step = |book: &mut Book, rand: &mut dyn FnMut(u32) -> u32, seq: &mut u32| {
                let sheets = book.sheet_names().count();
                let sheet = rand(sheets as u32) as usize;
                let pos = Pos::new(rand(5) + 1, rand(4) + 1);
                let other = Pos::new(rand(5) + 1, rand(4) + 1);
                let axis = if rand(2) == 0 { Axis::Rows } else { Axis::Columns };
                let (line, count) = (rand(4) + 1, rand(2) + 1);
                match rand(15) {
                    0..=3 => {
                        let _ = book.type_text(sheet, pos, &rand(50).to_string());
                    }
                    4 => {
                        let _ = book.type_text(sheet, pos, "");
                    }
                    5 => {
                        let _ = book.type_text(sheet, pos, &format!("={other}+1"));
                    }
                    6 => {
                        let _ = book.insert(sheet, axis, line, count);
                    }
                    7 => {
                        let _ = book.delete(sheet, axis, line, count);
                    }
                    8 => {
                        if sheets < 4 {
                            let _ = book.add_sheet();
                        }
                    }
                    9 => {
                        if sheets > 1 {
                            let _ = book.delete_sheet(sheet);
                        }
                    }
                    10 => {
                        *seq += 1;
                        let _ = book.rename_sheet(sheet, &format!("S{seq}"));
                    }
                    11 => {
                        let to = rand(sheets as u32) as usize;
                        let _ = book.move_sheet(sheet, to);
                    }
                    12..=13 => {
                        let _ = book.undo();
                    }
                    _ => {
                        let _ = book.redo();
                    }
                }
            };

            for _ in 0..10 {
                run_step(&mut book, &mut rand, &mut seq);
            }
            let saved = dump(&book);
            let saved_names: Vec<String> = book.sheet_names().map(str::to_owned).collect();
            book.clear_changes();

            for _ in 0..30 {
                run_step(&mut book, &mut rand, &mut seq);
                let structures = book.structures();
                let changes = book.changes();
                // Layout に structures を当てた結果が今のシートと整合することを確認。
                let mut layout = Layout::new(saved_names.iter().cloned());
                for s in &structures {
                    layout.apply(s);
                }
                for first in 0..saved_names.len() {
                    if let Some(now) = layout.now(first) {
                        assert_eq!(layout.name(first), book.sheet_names().nth(now), "seed {seed}");
                    }
                }
                // 保存時の内容に structures と changes を当てると、今の内容になることを確認。
                let replayed = replay(&saved, &structures, &changes);
                assert_eq!(dump(&replayed), dump(&book), "seed {seed}");
            }
        }
    }
}
