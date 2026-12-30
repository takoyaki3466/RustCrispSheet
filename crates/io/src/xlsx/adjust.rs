//! 行・列・シートの動きに合わせて、セル以外の部品の参照を直す。

use std::collections::HashSet;

use rust_crisp_sheet_core::{Area, Axis, Layout, Pos};

use rust_crisp_sheet_core::structured::areas;

use super::formula::{TableRef, rename_columns, rename_tables, repair_tables};
use super::xml::{Element, Node};

/// 直し方。どの部品にも同じものを使う。
pub struct Adjust<'a> {
    pub layout: &'a Layout,
    /// 名前の変わったテーブルの列（テーブル、前、後）。
    pub renames: &'a [(String, String, String)],
    /// 直した後のテーブル。名前は元のまま。
    pub tables: &'a [TableRef],
    /// 元のファイルにあったテーブル。
    pub old_tables: &'a [TableRef],
    /// 名前の変わったテーブル（前、後）。
    pub names: &'a [(String, String)],
}

impl Adjust<'_> {
    pub fn formula(&self, text: &str, home: Option<usize>) -> String {
        let renamed = rename_columns(&self.layout.formula(text, home), self.renames);
        let mut fixed = repair_tables(&renamed, self.tables, self.old_tables);
        // なくなったテーブルでも、セルが残っていれば番地で指せる。
        if fixed != renamed && !text.to_ascii_lowercase().contains("#this row") {
            // シートに属さない数式では、いつもシートの名前を付ける。
            let plain = areas(text, self.old_tables, home.unwrap_or(usize::MAX), Pos::new(1, 1));
            fixed = self.layout.formula(&plain, home);
        }
        rename_tables(&fixed, self.names)
    }

    /// 空白で区切られた範囲の並び。すべて消えたら `None`。
    fn areas(&self, text: &str, sheet: usize) -> Option<String> {
        let areas: Vec<String> = text
            .split_whitespace()
            .filter_map(|text| match Area::parse(text) {
                Some(area) => self.layout.area(sheet, area).map(|area| area.to_string()),
                None => Some(text.to_owned()),
            })
            .collect();
        (!areas.is_empty()).then(|| areas.join(" "))
    }

    /// 範囲を持つ属性を直す。範囲が消えたら `false`。属性がなければ `true`。
    fn area_attr(&self, element: &mut Element, name: &str, sheet: usize) -> bool {
        let Some(old) = element.attr(name) else { return true };
        match self.areas(&old, sheet) {
            Some(new) => {
                if new != old {
                    element.set_attr(name, Some(&new));
                }
                true
            }
            None => false,
        }
    }

    fn formula_attr(&self, element: &mut Element, name: &str, home: usize) {
        if let Some(old) = element.attr(name) {
            let new = self.formula(&old, Some(home));
            if new != old {
                element.set_attr(name, Some(&new));
            }
        }
    }

    /// 要素とその中を直す。残さないなら `false`。
    pub fn element(&self, element: &mut Element, sheet: usize) -> bool {
        let name = element.local().to_owned();
        let keep = match name.as_str() {
            "mergeCell" => {
                self.area_attr(element, "ref", sheet)
                    && element.attr("ref").is_some_and(|area| area.contains(':'))
            }
            "hyperlink" => {
                self.formula_attr(element, "location", sheet);
                self.area_attr(element, "ref", sheet)
            }
            "autoFilter" => self.filter(element, sheet),
            "sortState" | "sortCondition" | "comment" | "threadedComment" | "location" => {
                self.area_attr(element, "ref", sheet)
            }
            "conditionalFormatting" | "dataValidation" | "ignoredError" | "protectedRange" => {
                self.area_attr(element, "sqref", sheet)
            }
            "selection" => {
                if !self.area_attr(element, "activeCell", sheet) {
                    return false;
                }
                self.area_attr(element, "sqref", sheet)
            }
            "sheetView" => {
                self.view(element, sheet);
                true
            }
            "cellWatch" | "inputCells" => self.area_attr(element, "r", sheet),
            "cols" => {
                self.columns(element, sheet);
                element.has_elements()
            }
            "rowBreaks" => self.breaks(element, sheet, Axis::Rows),
            "colBreaks" => self.breaks(element, sheet, Axis::Columns),
            "cfvo" => {
                if element.attr("type").as_deref() == Some("formula") {
                    self.formula_attr(element, "val", sheet);
                }
                true
            }
            "twoCellAnchor" | "oneCellAnchor" | "anchor" => {
                self.anchor(element, sheet);
                true
            }
            "sp" => {
                self.formula_attr(element, "textlink", sheet);
                true
            }
            "formControlPr" => {
                for attribute in ["fmlaLink", "fmlaRange", "fmlaTxbx", "fmlaGroup"] {
                    self.formula_attr(element, attribute, sheet);
                }
                true
            }
            // x14 の範囲は、属性ではなく中の文字にある。
            "sqref" => {
                let old = element.text();
                match self.areas(&old, sheet) {
                    Some(new) => {
                        if new != old {
                            element.set_text(&new);
                        }
                        return true;
                    }
                    None => return false,
                }
            }
            "f"
            | "formula"
            | "formula1"
            | "formula2"
            | "calculatedColumnFormula"
            | "totalsRowFormula"
                if !element.has_elements() =>
            {
                let old = element.text();
                let new = self.formula(&old, Some(sheet));
                if new != old {
                    element.set_text(&new);
                }
                return true;
            }
            _ => true,
        };
        if !keep {
            return false;
        }
        let had: HashSet<String> =
            element.elements().map(|child| child.local().to_owned()).collect();
        if had.is_empty() {
            return true;
        }
        element.retain(|child| self.element(child, sheet));
        if name == "sparkline" {
            // 元の範囲が消えたスパークラインは、参照を書かない。「#REF!」と書くと、Excel は開かない。
            element.retain(|child| child.local() != "f" || !child.text().contains("#REF!"));
        }
        let lost = |child: &str| had.contains(child) && element.child(child).is_none();
        // 範囲の消えた決まりは、丸ごと消す。
        if lost("sqref") || (name == "sparklineGroup" && lost("sparklines")) {
            return false;
        }
        let is_list = matches!(
            name.as_str(),
            "mergeCells"
                | "dataValidations"
                | "conditionalFormattings"
                | "hyperlinks"
                | "ignoredErrors"
                | "protectedRanges"
                | "cellWatches"
                | "sparklines"
                | "sparklineGroups"
                | "ext"
                | "extLst"
        );
        if is_list {
            if !element.has_elements() {
                return false;
            }
            if element.attr("count").is_some() {
                let count = element.elements().count().to_string();
                element.set_attr("count", Some(&count));
            }
        }
        true
    }

    /// 表示の左上。固定した枠の中身が、固定した行や列に重なるファイルを Excel は開かない。
    fn view(&self, element: &mut Element, sheet: usize) {
        let corner = |element: &Element| {
            let area = element.attr("topLeftCell").and_then(|text| Area::parse(&text));
            area.map(|area| area.first)
        };
        if !self.area_attr(element, "topLeftCell", sheet) {
            element.set_attr("topLeftCell", None);
        }
        let start = corner(element).unwrap_or(Pos::new(1, 1));
        let Some(pane) = element.child_mut("pane") else { return };
        if !self.area_attr(pane, "topLeftCell", sheet) {
            pane.set_attr("topLeftCell", None);
        }
        let frozen = pane.attr("state").is_some_and(|state| state.starts_with("frozen"));
        if frozen {
            // 左上のセルが消えていたら、固定した枠のすぐ後ろから見せる。
            let at = corner(pane).unwrap_or(start);
            let split = |name| pane.attr(name).and_then(|n| n.parse::<f64>().ok()).unwrap_or(0.);
            let row = at.row.max(start.row + split("ySplit") as u32);
            let column = at.column.max(start.column + split("xSplit") as u32);
            pane.set_attr("topLeftCell", Some(&Pos::new(row, column).to_string()));
        }
    }

    /// 絞り込みの列の番号は、範囲の左端から数える。
    fn filter(&self, element: &mut Element, sheet: usize) -> bool {
        let Some(old) = element.attr("ref").and_then(|area| Area::parse(&area)) else {
            return true;
        };
        if !self.area_attr(element, "ref", sheet) {
            return false;
        }
        let Some(new) = self.layout.area(sheet, old) else { return false };
        element.retain(|child| {
            let index = child.attr("colId").and_then(|index| index.parse::<u32>().ok());
            let Some(index) = index.filter(|_| child.local() == "filterColumn") else {
                return true;
            };
            let column = old.first.column + index;
            let Some([column, _]) = self.layout.span(sheet, Axis::Columns, [column, column]) else {
                return false;
            };
            child.set_attr("colId", Some(&(column - new.first.column).to_string()));
            true
        });
        true
    }

    fn columns(&self, element: &mut Element, sheet: usize) {
        element.retain(|column| {
            let number = |name| column.attr(name).and_then(|number| number.parse::<u32>().ok());
            let (Some(first), Some(last)) = (number("min"), number("max")) else { return true };
            match self.layout.span(sheet, Axis::Columns, [first, last]) {
                Some([first, last]) => {
                    column.set_attr("min", Some(&first.to_string()));
                    column.set_attr("max", Some(&last.to_string()));
                    true
                }
                None => false,
            }
        });
    }

    fn breaks(&self, element: &mut Element, sheet: usize, axis: Axis) -> bool {
        element.retain(|child| {
            let Some(line) = child.attr("id").and_then(|id| id.parse().ok()) else { return true };
            match self.layout.span(sheet, axis, [line, line]) {
                Some([line, _]) => {
                    child.set_attr("id", Some(&line.to_string()));
                    true
                }
                None => false,
            }
        });
        let by_hand = element.elements().filter(|child| child.attr("man").is_some()).count();
        let count = element.elements().count();
        if element.attr("count").is_some() {
            element.set_attr("count", Some(&count.to_string()));
        }
        if element.attr("manualBreakCount").is_some() {
            element.set_attr("manualBreakCount", Some(&by_hand.to_string()));
        }
        count > 0
    }

    /// 図形やグラフの置き場所。行と列は0から数える。
    fn anchor(&self, element: &mut Element, sheet: usize) {
        let mode = element.attr("editAs").unwrap_or_default();
        if mode == "absolute" || !self.layout.lines_moved(sheet) {
            return;
        }
        let line = |element: &Element, corner: &str, part: &str| -> Option<u32> {
            element.child(corner)?.child(part)?.text().trim().parse().ok()
        };
        for (part, offset, axis) in
            [("col", "colOff", Axis::Columns), ("row", "rowOff", Axis::Rows)]
        {
            let Some(from) = line(element, "from", part) else { continue };
            let moved = |line: u32| self.layout.nearest(sheet, axis, line + 1) - 1;
            let gone = |line: u32| self.layout.span(sheet, axis, [line + 1; 2]).is_none();
            let (start, start_gone) = (moved(from), gone(from));
            set_corner(element, "from", part, start, start_gone.then_some(offset));
            let Some(to) = line(element, "to", part) else { continue };
            // 大きさを変えない図形は、左上と同じだけ動かす。
            if mode == "oneCell" {
                let end = (to + start).saturating_sub(from);
                set_corner(element, "to", part, end, None);
            } else {
                set_corner(element, "to", part, moved(to), gone(to).then_some(offset));
            }
        }
    }

    /// 古い形式の図形（メモの枠やボタン）。XML として正しくないこともあるので、文字のまま直す。
    pub fn vml(&self, text: &str, sheet: usize) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("<v:shape ") {
            let Some(length) = rest[start..].find("</v:shape>") else { break };
            let end = start + length + "</v:shape>".len();
            out.push_str(&rest[..start]);
            out.extend(self.vml_shape(&rest[start..end], sheet));
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    }

    fn vml_shape(&self, text: &str, sheet: usize) -> Option<String> {
        let mut text = text.to_owned();
        let find = |text: &str, tag: &str| -> Option<(usize, usize)> {
            let start = text.find(&format!("<x:{tag}>"))? + tag.len() + 4;
            Some((start, start + text[start..].find("</x:")?))
        };
        let number = |text: &str, tag: &str| -> Option<u32> {
            let (start, end) = find(text, tag)?;
            text[start..end].trim().parse().ok()
        };
        if let (Some(row), Some(column)) = (number(&text, "Row"), number(&text, "Column")) {
            // メモの付いたセルが消えたら、枠も消す。
            let at = self.layout.pos(sheet, Pos::new(row + 1, column + 1))?;
            for (tag, line) in [("Row", at.row - 1), ("Column", at.column - 1)] {
                let (start, end) = find(&text, tag)?;
                text.replace_range(start..end, &line.to_string());
            }
        }
        if let Some((start, end)) = find(&text, "Anchor") {
            let parts: Option<Vec<u32>> =
                text[start..end].split(',').map(|part| part.trim().parse().ok()).collect();
            if let Some(mut parts) = parts.filter(|parts| parts.len() == 8) {
                for (index, axis) in
                    [(0, Axis::Columns), (2, Axis::Rows), (4, Axis::Columns), (6, Axis::Rows)]
                {
                    parts[index] = self.layout.nearest(sheet, axis, parts[index] + 1) - 1;
                }
                let parts: Vec<String> = parts.iter().map(u32::to_string).collect();
                text.replace_range(start..end, &parts.join(", "));
            }
        }
        Some(text)
    }

    /// ピボットテーブルの元の範囲。
    pub fn pivot_source(&self, root: &mut Element) {
        let Some(source) =
            root.child_mut("cacheSource").and_then(|source| source.child_mut("worksheetSource"))
        else {
            return;
        };
        let Some(sheet) = source.attr("sheet").and_then(|name| self.layout.find(&name)) else {
            return;
        };
        if source.attr_local(true, "id").is_some() {
            return;
        }
        // 範囲が消えたときは、元の書き方のまま残す。更新したときに Excel が知らせる。
        self.area_attr(source, "ref", sheet);
        if let Some(name) = self.layout.name(sheet) {
            source.set_attr("sheet", Some(name));
        }
    }

    /// 名前の一覧。`position` は、元のファイルでのシートの番号から、
    /// （ブックでの初めの番号、新しいファイルでの番号）を引く。
    pub fn names(
        &self,
        element: &mut Element,
        position: impl Fn(usize) -> Option<(Option<usize>, usize)>,
    ) {
        element.retain(|name| {
            let mut home = None;
            if let Some(old) = name.attr("localSheetId") {
                let Some((first, new)) = old.parse().ok().and_then(&position) else { return false };
                home = first;
                name.set_attr("localSheetId", Some(&new.to_string()));
            }
            let old = name.text();
            let new = self.formula(&old, home);
            if new != old {
                name.set_text(&new);
            }
            true
        });
    }
}

/// 図形の角の行か列を変える。`offset` があれば、その端からのずれを0にする。
fn set_corner(element: &mut Element, corner: &str, part: &str, line: u32, offset: Option<&str>) {
    let Some(corner) = element.child_mut(corner) else { return };
    if let Some(part) = corner.child_mut(part) {
        part.set_text(&line.to_string());
    }
    if let Some(offset) = offset.and_then(|offset| corner.child_mut(offset)) {
        offset.set_text("0");
    }
}

/// `new` を、`before` のどれよりも後ろに置く。
pub fn insert_after(root: &mut Element, new: Element, before: &[&str]) {
    let at = root
        .children
        .iter()
        .rposition(|node| matches!(node, Node::Element(e) if before.contains(&e.local())))
        .map_or(0, |at| at + 1);
    root.children.insert(at, Node::Element(new));
}
