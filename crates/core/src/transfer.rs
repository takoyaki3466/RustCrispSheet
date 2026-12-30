//! セル範囲の移動（切り取り→貼り付け）。

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::address::{MAX_COLUMNS, MAX_ROWS, Pos};
use crate::book::{Book, Cell, EditError};
use crate::chart::SeriesName;
use crate::condition::{Condition, RuleKind, areas_bounds_and_origin};
use crate::extras::{BookSnapshot, ChartEntry, ExtrasEdit, SheetExtras};
use crate::history::Edit;
use crate::layout::Area;
use crate::refs::{self, Line, Shape};
use crate::style::{StyleSheet, normalize_area, overlaps};
use crate::validation::{self, ListSource, subtract_area};
use crate::value::{Content, Kept};

/// セル範囲の移動を断る理由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveError {
    NoSuchSheet,
    /// 移動元または移動先が表の端を超える。
    OutOfRange,
    /// 結合されたセルの一部だけにかかる。
    PartialMerge {
        sheet: usize,
        merge: Area,
    },
    Edit(EditError),
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MoveError::NoSuchSheet => f.write_str("シートがありません"),
            MoveError::OutOfRange => f.write_str("表の範囲を超えるため、移動できません"),
            MoveError::PartialMerge { merge, .. } => {
                write!(f, "結合されたセル（{merge}）の一部だけにかかるため、移動できません")
            }
            MoveError::Edit(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for MoveError {}

impl From<EditError> for MoveError {
    fn from(error: EditError) -> Self {
        MoveError::Edit(error)
    }
}

struct MovePlan<'a> {
    source_sheet: usize,
    src_area: Area,
    src_name: &'a str,
    target_sheet: usize,
    dst_area: Area,
    dst_name: &'a str,
    drow: i64,
    dcol: i64,
}

impl MovePlan<'_> {
    fn same_sheet(&self) -> bool {
        self.source_sheet == self.target_sheet
    }

    fn shift_pos(&self, pos: Pos) -> Pos {
        Pos::new(
            (i64::from(pos.row) + self.drow) as u32,
            (i64::from(pos.column) + self.dcol) as u32,
        )
    }

    fn shift_area(&self, area: Area) -> Area {
        Area { first: self.shift_pos(area.first), last: self.shift_pos(area.last) }
    }

    /// 数式の参照を移動に合わせて書き換える。
    /// `moved` が `true` のときは移動した数式自身、`false` のときはブックのほかの数式。
    fn rewrite_formula(&self, book: &Book, text: &str, owner_sheet: usize, moved: bool) -> String {
        let orig_sheet = if moved { self.source_sheet } else { owner_sheet };
        let final_sheet = if moved { self.target_sheet } else { owner_sheet };
        let same_sheet = self.same_sheet();
        refs::rewrite(text, |found| {
            if found.external || found.last_sheet.is_some() {
                return None;
            }
            let shape = found.shape?;
            let ref_sheet = match &found.sheet {
                Some(name) => book.sheet_index(name),
                None => Some(orig_sheet),
            };
            let ref_moved =
                ref_sheet == Some(self.source_sheet) && contains_area(self.src_area, shape.into());
            if ref_moved {
                let shifted = shift_shape(shape, self.drow, self.dcol);
                let prefix = if same_sheet {
                    found.prefix.to_owned()
                } else if found.sheet.is_none() && final_sheet == self.target_sheet {
                    String::new()
                } else {
                    format!("{}!", refs::quote_sheet(self.dst_name))
                };
                return Some(format!("{prefix}{shifted}"));
            }
            if moved && !same_sheet && found.sheet.is_none() {
                return Some(format!("{}!{shape}", refs::quote_sheet(self.src_name)));
            }
            None
        })
    }
}

impl Book {
    /// セル範囲を切り取って別の場所（同じシートまたは別シート）へ移す。
    /// 値・数式・表示形式・書式・完全に含まれる結合・条件付き書式・入力規則をまとめて移し、
    /// ブック全体の参照を追従させる。すべて1回の「元に戻す」で戻る。
    pub fn move_cells(
        &mut self,
        source_sheet: usize,
        source: Area,
        target_sheet: usize,
        target: Pos,
    ) -> std::result::Result<Area, MoveError> {
        let src_name = self.data(source_sheet).map_err(|_| MoveError::NoSuchSheet)?.name.clone();
        let dst_name = self.data(target_sheet).map_err(|_| MoveError::NoSuchSheet)?.name.clone();
        let src_area = normalize_area(source).ok_or(MoveError::OutOfRange)?;
        if !target.is_valid() {
            return Err(MoveError::OutOfRange);
        }
        let height = src_area.last.row - src_area.first.row;
        let width = src_area.last.column - src_area.first.column;
        let dest_last_row = target
            .row
            .checked_add(height)
            .filter(|&r| r <= MAX_ROWS)
            .ok_or(MoveError::OutOfRange)?;
        let dest_last_col = target
            .column
            .checked_add(width)
            .filter(|&c| c <= MAX_COLUMNS)
            .ok_or(MoveError::OutOfRange)?;
        let dst_area = Area { first: target, last: Pos::new(dest_last_row, dest_last_col) };

        let same_sheet = source_sheet == target_sheet;
        check_partial_merges(self, source_sheet, src_area, None)?;
        if same_sheet && src_area == dst_area {
            return Ok(dst_area);
        }
        let skip_moving = same_sheet.then_some(src_area);
        check_partial_merges(self, target_sheet, dst_area, skip_moving)?;
        self.check_pivot_move((source_sheet, src_area), (target_sheet, dst_area))?;

        let plan = MovePlan {
            source_sheet,
            src_area,
            src_name: &src_name,
            target_sheet,
            dst_area,
            dst_name: &dst_name,
            drow: i64::from(dst_area.first.row) - i64::from(src_area.first.row),
            dcol: i64::from(dst_area.first.column) - i64::from(src_area.first.column),
        };

        let sheet_updates = self.plan_cell_moves(&plan);
        let mut edits = Vec::new();
        for (sheet, cells) in sheet_updates {
            let changes = self.validated_changes(sheet, cells)?;
            if !changes.is_empty() {
                edits.push(Edit::Cells { sheet, changes });
            }
        }

        let before_extras = self.extras.snapshot();
        let after_extras = self.plan_extras_move(&before_extras, &plan);
        if after_extras != before_extras {
            edits.push(Edit::Extras(ExtrasEdit::Book {
                before: before_extras,
                after: after_extras,
            }));
        }

        if edits.is_empty() {
            return Ok(dst_area);
        }
        self.perform_many("セルの移動", edits)?;
        Ok(dst_area)
    }

    fn plan_cell_moves(&self, plan: &MovePlan<'_>) -> BTreeMap<usize, Vec<(Pos, Cell)>> {
        let src_cells = non_default_cells_in_area(self, plan.source_sheet, plan.src_area);
        let dst_cells = non_default_cells_in_area(self, plan.target_sheet, plan.dst_area);
        let mut per_sheet: BTreeMap<usize, BTreeMap<Pos, Cell>> = BTreeMap::new();

        // 元の範囲と上書きされる先の範囲を空にしてから、移動元を新しい場所へ置く。
        for &pos in src_cells.keys() {
            per_sheet.entry(plan.source_sheet).or_default().insert(pos, Cell::default());
        }
        for &pos in dst_cells.keys() {
            per_sheet.entry(plan.target_sheet).or_default().insert(pos, Cell::default());
        }
        for (pos, mut cell) in src_cells {
            cell.content = self.rewrite_moved_content(plan, pos, cell.content);
            per_sheet.entry(plan.target_sheet).or_default().insert(plan.shift_pos(pos), cell);
        }

        // ブックのほかの数式（移動元と、上書きされた移動先を除く）の参照を直す。
        let journal_len = self.journal_len();
        for sheet in 0..self.sheets.len() {
            let is_skipped = |pos: Pos| {
                (sheet == plan.source_sheet && plan.src_area.contains(pos))
                    || (sheet == plan.target_sheet && plan.dst_area.contains(pos))
            };
            for (pos, text) in self.formulas(sheet) {
                if is_skipped(pos) {
                    continue;
                }
                let rewritten = plan.rewrite_formula(self, &text, sheet, false);
                if rewritten != text {
                    let format = self.sheets[sheet].formats.get(&pos).cloned();
                    per_sheet
                        .entry(sheet)
                        .or_default()
                        .insert(pos, Cell { content: Content::Formula(rewritten), format });
                }
            }
            for (pos, kept) in self.kept(sheet) {
                if is_skipped(pos) {
                    continue;
                }
                let current = self.formula(sheet, pos).unwrap_or_else(|| kept.text.clone());
                let rewritten = plan.rewrite_formula(self, &current, sheet, false);
                if rewritten != current {
                    let format = self.sheets[sheet].formats.get(&pos).cloned();
                    let next = Arc::new(Kept {
                        text: rewritten,
                        value: kept.value.clone(),
                        reason: kept.reason.clone(),
                        since: journal_len,
                        home: sheet,
                    });
                    per_sheet
                        .entry(sheet)
                        .or_default()
                        .insert(pos, Cell { content: Content::Kept(next), format });
                }
            }
        }

        per_sheet.into_iter().map(|(sheet, cells)| (sheet, cells.into_iter().collect())).collect()
    }

    fn rewrite_moved_content(&self, plan: &MovePlan<'_>, pos: Pos, content: Content) -> Content {
        match content {
            Content::Formula(text) => {
                Content::Formula(plan.rewrite_formula(self, &text, plan.source_sheet, true))
            }
            Content::Kept(kept) => {
                let current =
                    self.formula(plan.source_sheet, pos).unwrap_or_else(|| kept.text.clone());
                let rewritten = plan.rewrite_formula(self, &current, plan.source_sheet, true);
                if rewritten == kept.text && kept.home == plan.target_sheet {
                    Content::Kept(kept)
                } else {
                    Content::Kept(Arc::new(Kept {
                        text: rewritten,
                        value: kept.value.clone(),
                        reason: kept.reason.clone(),
                        since: self.journal_len(),
                        home: plan.target_sheet,
                    }))
                }
            }
            other => other,
        }
    }

    fn plan_extras_move(&self, before: &BookSnapshot, plan: &MovePlan<'_>) -> BookSnapshot {
        let mut sheets = (*before.sheets).clone();
        let mut charts = (*before.charts).clone();

        move_styles(&mut sheets, plan);
        move_merges(&mut sheets, plan);
        move_conditions(self, &mut sheets, plan);
        move_validations(self, &mut sheets, plan);
        move_notes(&mut sheets, plan);
        crate::table::move_tables(
            &mut sheets,
            (plan.source_sheet, plan.src_area),
            (plan.target_sheet, plan.dst_area),
            |area| plan.shift_area(area),
        );
        let names =
            [plan.source_sheet, plan.target_sheet].map(|sheet| self.sheets[sheet].name.clone());
        crate::pivot::move_pivots(
            &mut sheets,
            (plan.source_sheet, plan.src_area),
            plan.target_sheet,
            &names,
            |area| plan.shift_area(area),
        );
        rewrite_charts(&mut charts, plan);

        let next_sheets =
            if sheets == *before.sheets { Arc::clone(&before.sheets) } else { Arc::new(sheets) };
        let next_charts =
            if charts == *before.charts { Arc::clone(&before.charts) } else { Arc::new(charts) };
        BookSnapshot { sheets: next_sheets, charts: next_charts }
    }
}

fn check_partial_merges(
    book: &Book,
    sheet: usize,
    area: Area,
    skip_inside: Option<Area>,
) -> std::result::Result<(), MoveError> {
    for &merge in book.merges(sheet).all() {
        if skip_inside.is_some_and(|skip| contains_area(skip, merge)) {
            continue;
        }
        if overlaps(merge, area) && !contains_area(area, merge) {
            return Err(MoveError::PartialMerge { sheet, merge });
        }
    }
    Ok(())
}

fn non_default_cells_in_area(book: &Book, sheet: usize, area: Area) -> BTreeMap<Pos, Cell> {
    let mut found = BTreeMap::new();
    book.visit_rows(sheet, |row, used| {
        if row < area.first.row {
            return true;
        }
        if row > area.last.row {
            return false;
        }
        for item in used {
            if item.column < area.first.column {
                continue;
            }
            if item.column > area.last.column {
                break;
            }
            if item.cell != Cell::default() {
                found.insert(Pos::new(row, item.column), item.cell.clone());
            }
        }
        true
    });
    for (pos, _) in book.kept(sheet) {
        if area.contains(pos) {
            found.entry(pos).or_insert_with(|| book.cell(sheet, pos));
        }
    }
    found
}

fn move_styles(sheets: &mut [SheetExtras], plan: &MovePlan<'_>) {
    if plan.same_sheet() {
        sheets[plan.source_sheet].style.move_area_within(plan.src_area, plan.dst_area);
    } else if plan.source_sheet < plan.target_sheet {
        let (left, right) = sheets.split_at_mut(plan.target_sheet);
        StyleSheet::move_area_between(
            &mut left[plan.source_sheet].style,
            plan.src_area,
            &mut right[0].style,
            plan.dst_area,
        );
    } else {
        let (left, right) = sheets.split_at_mut(plan.source_sheet);
        StyleSheet::move_area_between(
            &mut right[0].style,
            plan.src_area,
            &mut left[plan.target_sheet].style,
            plan.dst_area,
        );
    }
}

/// コメントをセルと一緒に動かす。返信つきのものは、動かせないので残す。
fn move_notes(sheets: &mut [SheetExtras], plan: &MovePlan<'_>) {
    let takes = |sheet: &SheetExtras, area: Area| -> Vec<Pos> {
        let own = sheet.notes.iter().filter(|(at, note)| area.contains(**at) && !note.thread);
        own.map(|(at, _)| *at).collect()
    };
    let moving = takes(&sheets[plan.source_sheet], plan.src_area);
    let mut taken = Vec::new();
    if !moving.is_empty() {
        let notes = Arc::make_mut(&mut sheets[plan.source_sheet].notes);
        taken.extend(moving.into_iter().filter_map(|at| Some((at, notes.remove(&at)?))));
    }
    let covered = takes(&sheets[plan.target_sheet], plan.dst_area);
    if covered.is_empty() && taken.is_empty() {
        return;
    }
    let notes = Arc::make_mut(&mut sheets[plan.target_sheet].notes);
    covered.iter().for_each(|at| drop(notes.remove(at)));
    for (at, note) in taken {
        notes.entry(plan.shift_area(Area::cell(at)).first).or_insert(note);
    }
}

fn move_merges(sheets: &mut [SheetExtras], plan: &MovePlan<'_>) {
    let moving: Vec<Area> = sheets[plan.source_sheet]
        .merges
        .all()
        .iter()
        .copied()
        .filter(|&merge| contains_area(plan.src_area, merge))
        .collect();
    if !moving.is_empty() {
        sheets[plan.source_sheet].merges.remove(plan.src_area);
    }
    sheets[plan.target_sheet].merges.remove(plan.dst_area);
    for merge in moving {
        let _ = sheets[plan.target_sheet].merges.add(plan.shift_area(merge));
    }
}

fn move_conditions(book: &Book, sheets: &mut [SheetExtras], plan: &MovePlan<'_>) {
    // 1. 移動元の範囲と重なる条件付き書式を切り出して移動後の形を作る。
    let mut moved_rules = Vec::new();
    for rule in sheets[plan.source_sheet].conditions.iter() {
        let old_origin = normalized_origin(&rule.areas);
        let mut inters = Vec::new();
        for &area in &rule.areas {
            if let Some(norm) = normalize_area(area)
                && let Some(inter) = intersect_area(norm, plan.src_area)
            {
                inters.push(inter);
            }
        }
        if inters.is_empty() {
            continue;
        }
        let mut piece = rule.clone();
        if let RuleKind::Format { condition: Condition::Formula(text), .. } = &mut piece.kind {
            if let (Some(from), Some((_, to))) = (old_origin, areas_bounds_and_origin(&inters))
                && from != to
            {
                *text = refs::translate(text, from, to);
            }
            *text = plan.rewrite_formula(book, text, plan.source_sheet, true);
        }
        piece.areas = inters.into_iter().map(|area| plan.shift_area(area)).collect();
        moved_rules.push(piece);
    }

    // 2. 移動元と上書きされる移動先から既存の範囲を除く。
    clear_conditions_in_area(&mut sheets[plan.source_sheet], plan.src_area);
    clear_conditions_in_area(&mut sheets[plan.target_sheet], plan.dst_area);

    // 3. ブック全体に残っている条件付き書式の数式参照を追従させる。
    for (sheet, extras) in sheets.iter_mut().enumerate() {
        if extras.conditions.is_empty() {
            continue;
        }
        let changed = extras.conditions.iter().any(|rule| match &rule.kind {
            RuleKind::Format { condition: Condition::Formula(text), .. } => {
                plan.rewrite_formula(book, text, sheet, false) != *text
            }
            _ => false,
        });
        if !changed {
            continue;
        }
        for rule in Arc::make_mut(&mut extras.conditions) {
            if let RuleKind::Format { condition: Condition::Formula(text), .. } = &mut rule.kind {
                *text = plan.rewrite_formula(book, text, sheet, false);
            }
        }
    }

    // 4. 移動した規則を移動先シートへ足す。
    if !moved_rules.is_empty() {
        Arc::make_mut(&mut sheets[plan.target_sheet].conditions).extend(moved_rules);
    }
}

fn clear_conditions_in_area(extras: &mut SheetExtras, cut: Area) {
    if extras.conditions.is_empty() {
        return;
    }
    let affected = extras.conditions.iter().any(|rule| {
        rule.areas.iter().any(|&area| normalize_area(area).is_some_and(|norm| overlaps(norm, cut)))
    });
    if !affected {
        return;
    }
    Arc::make_mut(&mut extras.conditions).retain_mut(|rule| {
        let old_origin = normalized_origin(&rule.areas);
        let mut rest = Vec::new();
        for &area in &rule.areas {
            if let Some(norm) = normalize_area(area) {
                subtract_area(norm, cut, &mut rest);
            }
        }
        rule.areas = rest;
        if rule.areas.is_empty() {
            return false;
        }
        if let (
            Some(from),
            Some((_, to)),
            RuleKind::Format { condition: Condition::Formula(text), .. },
        ) = (old_origin, areas_bounds_and_origin(&rule.areas), &mut rule.kind)
            && from != to
        {
            *text = refs::translate(text, from, to);
        }
        true
    });
}

fn move_validations(book: &Book, sheets: &mut [SheetExtras], plan: &MovePlan<'_>) {
    // 1. 移動元の範囲と重なる入力規則を切り出して移動後の形を作る。
    let mut moved_pieces: Vec<(Area, validation::Rule)> = Vec::new();
    for entry in sheets[plan.source_sheet].validations.entries() {
        let old_origin = entry.origin();
        for &area in &entry.areas {
            let Some(norm) = normalize_area(area) else { continue };
            let Some(inter) = intersect_area(norm, plan.src_area) else { continue };
            let mut rule = entry.rule.clone();
            match &mut rule.kind {
                validation::Kind::Formula(text) => {
                    if let Some(from) = old_origin
                        && from != inter.first
                    {
                        *text = refs::translate(text, from, inter.first);
                    }
                    *text = plan.rewrite_formula(book, text, plan.source_sheet, true);
                }
                validation::Kind::List(source) => {
                    rewrite_list_source(book, source, plan, plan.source_sheet, true);
                }
                _ => {}
            }
            moved_pieces.push((plan.shift_area(inter), rule));
        }
    }

    // 2. 移動元と上書きされる移動先の入力規則を外す。
    if !sheets[plan.source_sheet].validations.entries().is_empty() {
        Arc::make_mut(&mut sheets[plan.source_sheet].validations).clear(plan.src_area);
    }
    if !sheets[plan.target_sheet].validations.entries().is_empty() {
        Arc::make_mut(&mut sheets[plan.target_sheet].validations).clear(plan.dst_area);
    }

    // 3. ブック全体に残っている入力規則の参照を追従させる。
    for (sheet, extras) in sheets.iter_mut().enumerate() {
        let entries = extras.validations.entries();
        if entries.is_empty() {
            continue;
        }
        let mut updated = Vec::with_capacity(entries.len());
        let mut changed = false;
        for entry in entries {
            let mut rule = entry.rule.clone();
            match &mut rule.kind {
                validation::Kind::Formula(text) => {
                    let next = plan.rewrite_formula(book, text, sheet, false);
                    if next != *text {
                        *text = next;
                        changed = true;
                    }
                }
                validation::Kind::List(source) => {
                    let before = source.clone();
                    rewrite_list_source(book, source, plan, sheet, false);
                    if *source != before {
                        changed = true;
                    }
                }
                _ => {}
            }
            updated.push((entry.origin(), entry.areas.clone(), rule));
        }
        if !changed {
            continue;
        }
        let mut rebuilt = validation::Rules::new();
        for (old_origin, areas, rule) in updated {
            for area in areas {
                let mut part = rule.clone();
                if let (Some(from), validation::Kind::Formula(text)) = (old_origin, &mut part.kind)
                    && from != area.first
                {
                    *text = refs::translate(text, from, area.first);
                }
                rebuilt.set(area, part);
            }
        }
        extras.validations = Arc::new(rebuilt);
    }

    // 4. 移動した入力規則を移動先へ設定する。
    if !moved_pieces.is_empty() {
        let dst = Arc::make_mut(&mut sheets[plan.target_sheet].validations);
        for (area, rule) in moved_pieces {
            dst.set(area, rule);
        }
    }
}

fn rewrite_list_source(
    book: &Book,
    source: &mut ListSource,
    plan: &MovePlan<'_>,
    owner_sheet: usize,
    moved: bool,
) {
    let ListSource::Range { sheet, area } = source else { return };
    let orig_sheet = if moved { plan.source_sheet } else { owner_sheet };
    let final_sheet = if moved { plan.target_sheet } else { owner_sheet };
    let ref_sheet = match sheet.as_deref() {
        Some(name) => book.sheet_index(name),
        None => Some(orig_sheet),
    };
    let Some(norm) = normalize_area(*area) else { return };
    if ref_sheet == Some(plan.source_sheet) && contains_area(plan.src_area, norm) {
        *area = plan.shift_area(norm);
        if !plan.same_sheet() {
            *sheet = if final_sheet == plan.target_sheet {
                None
            } else {
                Some(plan.dst_name.to_owned())
            };
        }
    } else if moved && !plan.same_sheet() && sheet.is_none() {
        *sheet = Some(plan.src_name.to_owned());
    }
}

fn rewrite_charts(charts: &mut [ChartEntry], plan: &MovePlan<'_>) {
    for entry in charts {
        for series in &mut entry.chart.series {
            if let Some(SeriesName::Cell(sheet, pos)) = &mut series.name
                && *sheet == plan.source_sheet
                && plan.src_area.contains(*pos)
            {
                *sheet = plan.target_sheet;
                *pos = plan.shift_pos(*pos);
            }
            for target in [&mut series.categories, &mut series.values, &mut series.x_values] {
                if let Some((sheet, area)) = target
                    && *sheet == plan.source_sheet
                    && let Some(norm) = normalize_area(*area)
                    && contains_area(plan.src_area, norm)
                {
                    *sheet = plan.target_sheet;
                    *area = plan.shift_area(norm);
                }
            }
        }
    }
}

fn contains_area(outer: Area, inner: Area) -> bool {
    outer.first.row <= inner.first.row
        && inner.last.row <= outer.last.row
        && outer.first.column <= inner.first.column
        && inner.last.column <= outer.last.column
}

fn intersect_area(a: Area, b: Area) -> Option<Area> {
    let r0 = a.first.row.max(b.first.row);
    let r1 = a.last.row.min(b.last.row);
    let c0 = a.first.column.max(b.first.column);
    let c1 = a.last.column.min(b.last.column);
    (r0 <= r1 && c0 <= c1).then_some(Area { first: Pos::new(r0, c0), last: Pos::new(r1, c1) })
}

fn normalized_origin(areas: &[Area]) -> Option<Pos> {
    let normalized: Vec<Area> = areas.iter().copied().filter_map(normalize_area).collect();
    areas_bounds_and_origin(&normalized).map(|(_, origin)| origin)
}

fn shift_line(line: Line, delta: i64) -> Line {
    Line { at: (i64::from(line.at) + delta) as u32, fixed: line.fixed }
}

fn shift_shape(shape: Shape, drow: i64, dcol: i64) -> Shape {
    match shape {
        Shape::Cell { row, column } => {
            Shape::Cell { row: shift_line(row, drow), column: shift_line(column, dcol) }
        }
        Shape::Area { rows: [r0, r1], columns: [c0, c1] } => Shape::Area {
            rows: [shift_line(r0, drow), shift_line(r1, drow)],
            columns: [shift_line(c0, dcol), shift_line(c1, dcol)],
        },
        Shape::Rows([r0, r1]) => Shape::Rows([shift_line(r0, drow), shift_line(r1, drow)]),
        Shape::Columns([c0, c1]) => Shape::Columns([shift_line(c0, dcol), shift_line(c1, dcol)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::{Chart, ChartKind, LegendPosition, Placement, Series, StackMode};
    use crate::condition::{Color as CondColor, Compare, Format as CondFormat, Rule as CondRule};
    use crate::style::{Color, StylePatch};
    use crate::value::Value;

    fn pos(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    #[derive(Clone, Debug, PartialEq)]
    struct SheetSnapshot {
        name: String,
        cells: Vec<(Pos, Cell, Value)>,
        extras: SheetExtras,
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Snapshot {
        revision: u64,
        sheets: Vec<SheetSnapshot>,
        charts: Vec<ChartEntry>,
    }

    fn snapshot(book: &Book) -> Snapshot {
        let mut sheets = Vec::new();
        for (sheet, name) in book.sheet_names().enumerate() {
            let mut cells = Vec::new();
            book.visit_rows(sheet, |row, used| {
                for item in used {
                    let at = Pos::new(row, item.column);
                    cells.push((at, item.cell.clone(), book.value(sheet, at)));
                }
                true
            });
            sheets.push(SheetSnapshot {
                name: name.to_owned(),
                cells,
                extras: book.extras(sheet).clone(),
            });
        }
        Snapshot { revision: book.revision(), sheets, charts: book.charts().to_vec() }
    }

    #[test]
    fn move_same_sheet_updates_formulas_styles_merges_and_undo() {
        let mut book = Book::new();
        book.type_text(0, pos("A1"), "10").unwrap();
        book.type_text(0, pos("A2"), "20").unwrap();
        book.type_text(0, pos("B1"), "=A1+D1").unwrap();
        book.type_text(0, pos("D1"), "5").unwrap();
        // 移動範囲に全体が含まれる参照（A1:A2）と、一部だけ重なる参照（A1:A3）。
        book.type_text(0, pos("E1"), "=SUM(A1:A2)+$A$1").unwrap();
        book.type_text(0, pos("E2"), "=SUM(A1:A3)").unwrap();
        book.type_text(0, pos("A1"), "10.00").unwrap();
        book.apply_style(
            0,
            area("A1:B2"),
            &StylePatch {
                bold: Some(true),
                fill: Some(Some(Color::new(255, 240, 200))),
                ..Default::default()
            },
        )
        .unwrap();
        book.merge_cells(0, area("A2:B2")).unwrap();
        let before = snapshot(&book);

        let moved = book.move_cells(0, area("A1:B2"), 0, pos("C3")).unwrap();
        assert_eq!(moved, area("C3:D4"));
        assert_eq!(book.undo_label(), Some("セルの移動"));

        // 元の場所は値・表示形式・書式・結合すべて空になる。
        assert_eq!(book.cell(0, pos("A1")), Cell::default());
        assert_eq!(book.cell(0, pos("B1")), Cell::default());
        assert!(!book.style(0).get(pos("A1")).bold);
        assert_eq!(book.style(0).get(pos("A1")).fill, None);
        assert_eq!(book.merges(0).all(), &[area("C4:D4")]);

        // 移動先に値・表示形式・書式が移る。
        assert_eq!(book.value(0, pos("C3")), Value::Number(10.0));
        assert_eq!(book.cell(0, pos("C3")).format.as_deref(), Some("0.00"));
        assert!(book.style(0).get(pos("C3")).bold);
        assert_eq!(book.style(0).get(pos("C3")).fill, Some(Color::new(255, 240, 200)));

        // 動かした数式：一緒に動いた A1 は C3 へ、外の D1 は変えない。
        assert_eq!(book.formula(0, pos("D3")).as_deref(), Some("=C3+D1"));
        assert_eq!(book.value(0, pos("D3")), Value::Number(15.0));

        // ほかの数式：完全に含まれる参照は移動先へ（$ も維持）、一部だけ重なる参照は不変。
        assert_eq!(book.formula(0, pos("E1")).as_deref(), Some("=SUM(C3:C4)+$C$3"));
        assert_eq!(book.value(0, pos("E1")), Value::Number(40.0));
        assert_eq!(book.formula(0, pos("E2")).as_deref(), Some("=SUM(A1:A3)"));

        let after = snapshot(&book);
        book.undo().unwrap();
        assert_eq!(snapshot(&book), before);
        book.redo().unwrap();
        assert_eq!(snapshot(&book), after);
    }

    #[test]
    fn move_across_sheets_qualifies_unmoved_refs_and_follows_comoved_refs() {
        let mut book = Book::new();
        book.add_sheet().unwrap();
        book.add_sheet().unwrap();
        book.rename_sheet(0, "売上 表").unwrap();
        book.rename_sheet(1, "Summary").unwrap();

        book.type_text(0, pos("A1"), "100").unwrap();
        book.type_text(0, pos("C1"), "7").unwrap();
        // A1 は一緒に動く、C1 は元シートに残る。
        book.type_text(0, pos("A2"), "=A1+C1").unwrap();
        // 元シートに残る数式と、別シートの数式。
        book.type_text(0, pos("D1"), "=A1*2").unwrap();
        book.type_text(0, pos("D2"), "=SUM(A1:B1)").unwrap();
        book.type_text(2, pos("A1"), "='売上 表'!A1+1").unwrap();
        let before = snapshot(&book);

        let dest = book.move_cells(0, area("A1:A2"), 1, pos("B2")).unwrap();
        assert_eq!(dest, area("B2:B3"));

        // 動かした数式：A1 は一緒なので B2、C1 は元シート名が付いて '売上 表'!C1。
        assert_eq!(book.formula(1, pos("B3")).as_deref(), Some("=B2+'売上 表'!C1"));
        assert_eq!(book.value(1, pos("B3")), Value::Number(107.0));

        // 元シートの完全包含参照は Summary!B2 へ、一部重なり（A1:B1）は不変。
        assert_eq!(book.formula(0, pos("D1")).as_deref(), Some("=Summary!B2*2"));
        assert_eq!(book.value(0, pos("D1")), Value::Number(200.0));
        assert_eq!(book.formula(0, pos("D2")).as_deref(), Some("=SUM(A1:B1)"));

        // 第3シートの参照も Summary!B2 へ追従。
        assert_eq!(book.formula(2, pos("A1")).as_deref(), Some("=Summary!B2+1"));
        assert_eq!(book.value(2, pos("A1")), Value::Number(101.0));

        let after = snapshot(&book);
        book.undo().unwrap();
        assert_eq!(snapshot(&book), before);
        book.redo().unwrap();
        assert_eq!(snapshot(&book), after);
    }

    #[test]
    fn overlapping_moves_preserve_values_styles_and_merges() {
        let mut book = Book::new();
        book.type_text(0, pos("A1"), "1").unwrap();
        // A2 は意図的に空。
        book.type_text(0, pos("A3"), "3").unwrap();
        book.type_text(0, pos("A4"), "old").unwrap();
        book.type_text(0, pos("C1"), "=SUM(A1:A3)").unwrap();
        book.apply_style(0, area("A1"), &StylePatch { bold: Some(true), ..Default::default() })
            .unwrap();
        book.merge_cells(0, area("A3:B3")).unwrap();
        let before = snapshot(&book);

        // 1行下へ重なって移動（A1:B3 -> A2:B4）。
        book.move_cells(0, area("A1:B3"), 0, pos("A2")).unwrap();
        assert_eq!(book.value(0, pos("A1")), Value::Empty);
        assert_eq!(book.value(0, pos("A2")), Value::Number(1.0));
        assert_eq!(book.value(0, pos("A3")), Value::Empty);
        assert_eq!(book.value(0, pos("A4")), Value::Number(3.0));
        assert!(!book.style(0).get(pos("A1")).bold);
        assert!(book.style(0).get(pos("A2")).bold);
        assert_eq!(book.merges(0).all(), &[area("A4:B4")]);
        assert_eq!(book.formula(0, pos("C1")).as_deref(), Some("=SUM(A2:A4)"));
        assert_eq!(book.value(0, pos("C1")), Value::Number(4.0));

        book.undo().unwrap();
        assert_eq!(snapshot(&book), before);
    }

    #[test]
    fn partial_merge_out_of_range_and_same_place_noop() {
        let mut book = Book::new();
        book.type_text(0, pos("A1"), "x").unwrap();
        book.merge_cells(0, area("A1:C1")).unwrap();
        book.merge_cells(0, area("E1:G1")).unwrap();
        let before = snapshot(&book);

        // 移動元が結合の一部だけにかかる → 断る。
        assert_eq!(
            book.move_cells(0, area("A1:B1"), 0, pos("A3")),
            Err(MoveError::PartialMerge { sheet: 0, merge: area("A1:C1") })
        );
        // 移動先が結合の一部だけにかかる → 断る。
        assert_eq!(
            book.move_cells(0, area("A1:C1"), 0, pos("D1")),
            Err(MoveError::PartialMerge { sheet: 0, merge: area("E1:G1") })
        );
        // 端からはみ出す・不正シート → 断る。
        assert_eq!(
            book.move_cells(0, area("A1:C1"), 0, Pos::new(1, MAX_COLUMNS - 1)),
            Err(MoveError::OutOfRange)
        );
        assert_eq!(
            book.move_cells(0, area("A1:C1"), 0, Pos::new(MAX_ROWS, MAX_COLUMNS)),
            Err(MoveError::OutOfRange)
        );
        assert_eq!(book.move_cells(5, area("A1"), 0, pos("B1")), Err(MoveError::NoSuchSheet));
        assert_eq!(book.move_cells(0, area("A1:C1"), 5, pos("B1")), Err(MoveError::NoSuchSheet));
        assert_eq!(snapshot(&book), before);

        // 同じ場所への移動（逆向き範囲でも）は履歴に積まない。
        let same =
            book.move_cells(0, Area { first: pos("C1"), last: pos("A1") }, 0, pos("A1")).unwrap();
        assert_eq!(same, area("A1:C1"));
        assert_eq!(snapshot(&book), before);

        // 移動先の結合を丸ごと覆う移動は許可され、上書きされる。
        book.move_cells(0, area("A1:C1"), 0, pos("E1")).unwrap();
        assert_eq!(book.merges(0).all(), &[area("E1:G1")]);
        assert_eq!(book.value(0, pos("E1")), Value::Text("x".into()));
        book.undo().unwrap();
        assert_eq!(snapshot(&book), before);
    }

    #[test]
    fn conditions_validations_and_charts_move_and_update_refs() {
        let mut book = Book::new();
        book.add_sheet().unwrap();
        book.type_text(0, pos("A1"), "東京").unwrap();
        book.type_text(0, pos("A2"), "大阪").unwrap();
        book.type_text(0, pos("B1"), "100").unwrap();
        book.type_text(0, pos("B2"), "200").unwrap();

        // 移動する条件付き書式（A1:A2）と、移動元を参照する条件付き書式（C1:C2）。
        book.add_condition(
            0,
            CondRule {
                areas: vec![area("A1:A2")],
                priority: 1,
                stop_if_true: false,
                kind: RuleKind::Format {
                    condition: Condition::Formula("=B1>50".into()),
                    format: CondFormat { bold: Some(true), ..Default::default() },
                },
            },
        )
        .unwrap();
        book.add_condition(
            0,
            CondRule {
                areas: vec![area("C1:C2")],
                priority: 2,
                stop_if_true: false,
                kind: RuleKind::Format {
                    condition: Condition::Formula("=C1>SUM(B1:B2)".into()),
                    format: CondFormat {
                        text: Some(CondColor::new(200, 0, 0)),
                        ..Default::default()
                    },
                },
            },
        )
        .unwrap();

        // 移動する入力規則（B1:B2）と、移動元を参照する一覧入力規則（Sheet2!A1）。
        book.set_validation(
            0,
            area("B1:B2"),
            validation::Rule::new(validation::Kind::Integer {
                op: Compare::GreaterThan,
                first: 0,
                second: None,
            }),
        )
        .unwrap();
        book.set_validation(
            1,
            area("A1"),
            validation::Rule::new(validation::Kind::List(ListSource::Range {
                sheet: Some("Sheet1".into()),
                area: area("A1:A2"),
            })),
        )
        .unwrap();

        // グラフ（完全包含される系列と、一部だけ重なる系列）。
        let chart_id = book
            .add_chart(Chart {
                sheet: 0,
                kind: ChartKind::Column(StackMode::Clustered),
                title: None,
                series: vec![
                    Series {
                        name: Some(SeriesName::Cell(0, pos("A1"))),
                        categories: Some((0, area("A1:A2"))),
                        values: Some((0, area("B1:B2"))),
                        x_values: None,
                        color: None,
                    },
                    Series {
                        name: None,
                        categories: None,
                        // B1:B3 は A1:B2 と一部だけ重なるので変わらない。
                        values: Some((0, area("B1:B3"))),
                        x_values: None,
                        color: None,
                    },
                ],
                x_axis: Default::default(),
                y_axis: Default::default(),
                legend: LegendPosition::Bottom,
                placement: Placement::default(),
            })
            .unwrap();
        let before = snapshot(&book);

        // A1:B2 を Sheet2 の D3:E4 へ移動。
        book.move_cells(0, area("A1:B2"), 1, pos("D3")).unwrap();

        // Sheet1 の条件付き書式：A1:A2 は消え、C1:C2 の数式参照は Sheet2!E3:E4 へ更新。
        assert_eq!(book.conditions(0).len(), 1);
        assert_eq!(
            book.conditions(0)[0].kind,
            RuleKind::Format {
                condition: Condition::Formula("=C1>SUM(Sheet2!E3:E4)".into()),
                format: CondFormat { text: Some(CondColor::new(200, 0, 0)), ..Default::default() },
            }
        );
        // Sheet2 へ移った条件付き書式：B1 も一緒に動いたので E3 を指す。
        assert_eq!(book.conditions(1).len(), 1);
        assert_eq!(book.conditions(1)[0].areas, vec![area("D3:D4")]);
        assert_eq!(
            book.conditions(1)[0].kind,
            RuleKind::Format {
                condition: Condition::Formula("=E3>50".into()),
                format: CondFormat { bold: Some(true), ..Default::default() },
            }
        );

        // 入力規則：Sheet1!B1:B2 は Sheet2!E3:E4 へ移動し、Sheet2!A1 の一覧範囲も追従。
        assert!(book.validations(0).get(pos("B1")).is_none());
        assert!(book.validations(1).get(pos("E3")).is_some());
        assert_eq!(
            book.validations(1).get(pos("A1")).unwrap().kind,
            validation::Kind::List(ListSource::Range { sheet: None, area: area("D3:D4") })
        );

        // グラフ：完全包含の系列0は Sheet2 へ追従、一部重なりの系列1は不変。
        let chart = book.chart(chart_id).unwrap();
        assert_eq!(chart.series[0].name, Some(SeriesName::Cell(1, pos("D3"))));
        assert_eq!(chart.series[0].categories, Some((1, area("D3:D4"))));
        assert_eq!(chart.series[0].values, Some((1, area("E3:E4"))));
        assert_eq!(chart.series[1].values, Some((0, area("B1:B3"))));

        let after = snapshot(&book);
        book.undo().unwrap();
        assert_eq!(snapshot(&book), before);
        book.redo().unwrap();
        assert_eq!(snapshot(&book), after);
    }

    #[test]
    fn full_column_and_full_row_move_without_scanning_empty_cells() {
        let mut book = Book::new();
        book.type_text(0, Pos::new(MAX_ROWS, 1), "末尾").unwrap();
        book.type_text(0, pos("C1"), "=A1048576").unwrap();
        book.apply_style(0, area("A:A"), &StylePatch { italic: Some(true), ..Default::default() })
            .unwrap();
        let before = snapshot(&book);

        book.move_cells(0, area("A:A"), 0, pos("B1")).unwrap();
        assert_eq!(book.value(0, Pos::new(MAX_ROWS, 1)), Value::Empty);
        assert_eq!(book.value(0, Pos::new(MAX_ROWS, 2)), Value::Text("末尾".into()));
        assert!(!book.style(0).get(Pos::new(MAX_ROWS, 1)).italic);
        assert!(book.style(0).get(Pos::new(MAX_ROWS, 2)).italic);
        assert_eq!(book.formula(0, pos("C1")).as_deref(), Some("=B1048576"));
        assert_eq!(book.value(0, pos("C1")), Value::Text("末尾".into()));

        book.undo().unwrap();
        assert_eq!(snapshot(&book), before);
    }

    #[test]
    fn random_moves_undo_and_redo_match_initial_final_and_revision() {
        for seed in 1u64..=12 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5A5A_A5A5;
            let mut next = |limit: u32| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % u64::from(limit)) as u32
            };

            let mut book = Book::new();
            book.add_sheet().unwrap();
            let initial = snapshot(&book);
            let mut applied = 0usize;

            for _ in 0..35 {
                let before_rev = book.revision();
                let sheet = next(2) as usize;
                let r1 = next(6) + 1;
                let c1 = next(5) + 1;
                let r2 = (r1 + next(3)).min(8);
                let c2 = (c1 + next(3)).min(7);
                let rect = Area { first: Pos::new(r1, c1), last: Pos::new(r2, c2) };

                match next(12) {
                    0..=2 => {
                        let text = match next(5) {
                            0 => next(50).to_string(),
                            1 => format!("=A1+{}", next(10)),
                            2 => format!("=SUM(A1:{})", Pos::new(r2, c2)),
                            3 => format!("=Sheet1!{}+1", Pos::new(r1, c1)),
                            _ => String::new(),
                        };
                        let _ = book.type_text(sheet, Pos::new(r1, c1), &text);
                    }
                    3 => {
                        let patch = StylePatch {
                            bold: Some(next(2) == 0),
                            fill: Some((next(2) == 0).then(|| Color::new(220, 230, 240))),
                            ..Default::default()
                        };
                        let _ = book.apply_style(sheet, rect, &patch);
                    }
                    4 => {
                        let _ = book.merge_cells_clearing(sheet, rect);
                    }
                    5 => {
                        let _ = book.add_condition(
                            sheet,
                            CondRule {
                                areas: vec![rect],
                                priority: 1,
                                stop_if_true: false,
                                kind: RuleKind::Format {
                                    condition: Condition::Formula(format!("={}>10", rect.first)),
                                    format: CondFormat { italic: Some(true), ..Default::default() },
                                },
                            },
                        );
                    }
                    6 => {
                        let _ = book.set_validation(
                            sheet,
                            rect,
                            validation::Rule::new(validation::Kind::List(ListSource::Range {
                                sheet: None,
                                area: area("A1:A3"),
                            })),
                        );
                    }
                    7 => {
                        let _ = book.add_chart(Chart {
                            sheet,
                            kind: ChartKind::Line,
                            title: None,
                            series: vec![Series {
                                name: Some(SeriesName::Cell(sheet, rect.first)),
                                categories: Some((sheet, rect)),
                                values: Some((sheet, rect)),
                                x_values: None,
                                color: None,
                            }],
                            x_axis: Default::default(),
                            y_axis: Default::default(),
                            legend: LegendPosition::Bottom,
                            placement: Placement::default(),
                        });
                    }
                    _ => {
                        let dst_sheet = next(2) as usize;
                        let dst = Pos::new(next(6) + 1, next(5) + 1);
                        let _ = book.move_cells(sheet, rect, dst_sheet, dst);
                    }
                }
                if book.revision() != before_rev {
                    applied += 1;
                }
            }

            let final_snap = snapshot(&book);
            for _ in 0..applied {
                book.undo().unwrap();
            }
            assert_eq!(snapshot(&book), initial, "seed {seed}: 全部元に戻したとき");
            for _ in 0..applied {
                book.redo().unwrap();
            }
            assert_eq!(snapshot(&book), final_snap, "seed {seed}: 全部やり直したとき");
        }
    }
}
