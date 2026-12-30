//! M4 のワークスペース操作（書式・結合・並べ替え・フィルター・検索と置換・枠の固定・コマンド検索）。
//! すべての変更操作は `commit_before_action` を通してから `Book` の API を呼ぶ。

use std::sync::Arc;

use rust_crisp_sheet_core::address::Pos;
use rust_crisp_sheet_core::style::{Border, BorderKind, CellStyle, Horizontal, StylePatch};
use rust_crisp_sheet_core::{
    Area, ColumnKind, EditError, Frozen, MergeCellsError, SortExecError, filter, sort,
};

use crate::grid::commands::CommandContext;
use crate::grid::m4::{
    FilterPanelState, FindScopeKind, MergePromptState, SidePanel, SortBreaks, SortPanelState,
    detect_table_area, plan_number_format,
};
use crate::grid::state::WorkspaceState;

/// フィルター状態の表示用サマリー。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterStatus {
    pub has_filter: bool,
    pub has_conditions: bool,
    pub hidden_count: usize,
    pub total_data_rows: usize,
}

fn sort_while_saving() -> SortExecError {
    SortExecError::Edit(EditError::Engine("保存中のため変更できません".to_owned()))
}

impl WorkspaceState {
    // ---- 書式・罫線・表示形式 ----

    pub fn active_style(&self) -> Arc<CellStyle> {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let pos = doc.sheet_view().selection.active;
        doc.read_book(|b| b.style(sheet).get(pos)).unwrap_or_else(|| Arc::new(CellStyle::default()))
    }

    pub fn active_format(&self) -> Option<Arc<str>> {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let pos = doc.sheet_view().selection.active;
        doc.read_book(|b| b.cell(sheet, pos).format).flatten()
    }

    pub fn apply_style_patch(&mut self, patch: &StylePatch) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let Some(res) = self.doc_mut().write_book(|b| b.apply_style(sheet, area, patch)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res
    }

    pub fn toggle_bold(&mut self) -> Result<(), EditError> {
        let next = !self.active_style().bold;
        self.apply_style_patch(&StylePatch { bold: Some(next), ..Default::default() })
    }

    pub fn toggle_italic(&mut self) -> Result<(), EditError> {
        let next = !self.active_style().italic;
        self.apply_style_patch(&StylePatch { italic: Some(next), ..Default::default() })
    }

    pub fn toggle_underline(&mut self) -> Result<(), EditError> {
        let next = !self.active_style().underline;
        self.apply_style_patch(&StylePatch { underline: Some(next), ..Default::default() })
    }

    pub fn toggle_strikethrough(&mut self) -> Result<(), EditError> {
        let next = !self.active_style().strikethrough;
        self.apply_style_patch(&StylePatch { strikethrough: Some(next), ..Default::default() })
    }

    pub fn toggle_wrap(&mut self) -> Result<(), EditError> {
        let next = !self.active_style().wrap;
        self.apply_style_patch(&StylePatch { wrap: Some(next), ..Default::default() })
    }

    pub fn adjust_indent(&mut self, delta: i16) -> Result<(), EditError> {
        let cur = i16::from(self.active_style().indent);
        let next = (cur + delta).clamp(0, 20) as u8;
        self.apply_style_patch(&StylePatch { indent: Some(next), ..Default::default() })
    }

    pub fn set_outer_border(&mut self, border: Border) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let Some(res) = self.doc_mut().write_book(|b| b.set_outer_border(sheet, area, border))
        else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res
    }

    pub fn set_grid_borders(&mut self, border: Border) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let Some(res) = self.doc_mut().write_book(|b| b.set_grid_borders(sheet, area, border))
        else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res
    }

    pub fn clear_borders(&mut self) -> Result<(), EditError> {
        self.set_grid_borders(Border::NONE)
    }

    pub fn set_number_format(&mut self, format_str: Option<&str>) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let writes = self
            .doc()
            .read_book(|b| plan_number_format(b, sheet, area, format_str))
            .ok_or_else(|| EditError::Engine("保存中のため変更できません".to_owned()))?;
        if writes.is_empty() {
            return Ok(());
        }
        let Some(res) = self.doc_mut().write_book(|b| b.set_cells(sheet, "表示形式の変更", writes))
        else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res
    }

    /// 選んでいるセルの列の型（P1）。
    pub fn active_column_kind(&self) -> ColumnKind {
        let (sheet, at) = (self.doc().active_sheet, self.active_cell());
        self.doc().read_book(|b| b.column_kind(sheet, at.column)).unwrap_or_default()
    }

    /// 選んでいる範囲の列の型を選ぶ。入っている中身は変えない。
    pub fn set_column_kind(&mut self, kind: ColumnKind) -> Result<(), EditError> {
        self.commit_before_action()?;
        let (sheet, area) = (self.doc().active_sheet, self.selection_area());
        let columns = area.first.column..=area.last.column;
        self.doc_mut()
            .write_book(|b| b.set_column_kinds(sheet, columns, kind))
            .unwrap_or_else(|| Err(EditError::Engine("保存中のため変更できません".to_owned())))
    }

    // ---- 結合と「選択範囲内で中央」（P8） ----

    /// 結合せず「選択範囲内で中央」を適用する（P8 で先に勧める安全な方法）。
    pub fn set_center_across(&mut self) -> Result<(), EditError> {
        self.merge_prompt = None;
        self.apply_style_patch(&StylePatch {
            horizontal: Some(Horizontal::CenterAcross),
            ..Default::default()
        })
    }

    /// セル結合の確認状態を作る。必ず「選択範囲内で中央」を先に勧め、
    /// 左上以外に中身のあるセルがあれば個数を示す（P8）。
    pub fn request_merge(&mut self) -> Result<(), String> {
        self.commit_before_action().map_err(|e| e.to_string())?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        if area.first == area.last {
            return Err("2つ以上のセルを選んでください".to_owned());
        }
        let (values_to_clear, overlap_reason) =
            self.doc()
                .read_book(|b| {
                    let overlap =
                        b.merges(sheet).intersecting(area).first().map(|m| {
                            format!("既存の結合（{m}）と重なっているため、結合できません")
                        });
                    let mut count = 0usize;
                    b.visit_rows(sheet, |row, used| {
                        if row < area.first.row {
                            return true;
                        }
                        if row > area.last.row {
                            return false;
                        }
                        for item in used {
                            if !(area.first.column..=area.last.column).contains(&item.column) {
                                continue;
                            }
                            let pos = Pos::new(row, item.column);
                            if pos != area.first
                                && item.cell.content != rust_crisp_sheet_core::Content::Empty
                            {
                                count += 1;
                            }
                        }
                        true
                    });
                    (count, overlap)
                })
                .ok_or_else(|| "保存中のため変更できません".to_owned())?;

        self.merge_prompt = Some(MergePromptState { area, values_to_clear, overlap_reason });
        Ok(())
    }

    /// 確認後に実際の結合を実行する。
    /// `allow_clearing == false` で中身のあるセルがあれば `MergeCellsError::HasValues` を返す。
    pub fn confirm_merge_cells(&mut self, allow_clearing: bool) -> Result<Area, MergeCellsError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.merge_prompt.as_ref().map_or_else(|| self.selection_area(), |p| p.area);
        let Some(res) = self.doc_mut().write_book(|b| {
            if allow_clearing {
                b.merge_cells_clearing(sheet, area)
            } else {
                b.merge_cells(sheet, area)
            }
        }) else {
            return Err(MergeCellsError::Edit(EditError::Engine(
                "保存中のため変更できません".to_owned(),
            )));
        };
        let merged = res?;
        self.merge_prompt = None;
        self.select_cell(merged.first, false);
        Ok(merged)
    }

    pub fn unmerge_selection(&mut self) -> Result<usize, EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let Some(res) = self.doc_mut().write_book(|b| b.unmerge_cells(sheet, area)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        let removed = res?;
        Ok(removed.len())
    }

    // ---- 枠の固定 ----

    pub fn current_frozen(&self) -> Frozen {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        doc.read_book(|b| b.frozen(sheet)).unwrap_or_default()
    }

    pub fn set_frozen(&mut self, frozen: Frozen) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let Some(res) = self.doc_mut().write_book(|b| b.set_frozen(sheet, frozen)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res?;
        // 固定を変えたらスクロールを先頭へ戻し、見失わないようにする。
        let scroll = &mut self.doc_mut().sheet_view_mut().scroll;
        scroll.x = 0.;
        scroll.y = 0.;
        Ok(())
    }

    pub fn freeze_top_row(&mut self) -> Result<(), EditError> {
        self.set_frozen(Frozen::new(1, 0))
    }

    pub fn freeze_first_col(&mut self) -> Result<(), EditError> {
        self.set_frozen(Frozen::new(0, 1))
    }

    pub fn freeze_at_active(&mut self) -> Result<(), EditError> {
        let active = self.active_cell();
        let rows = active.row.saturating_sub(1);
        let cols = active.column.saturating_sub(1);
        if rows == 0 && cols == 0 {
            return Err(EditError::OutOfRange);
        }
        self.set_frozen(Frozen::new(rows, cols))
    }

    pub fn unfreeze(&mut self) -> Result<(), EditError> {
        self.set_frozen(Frozen::default())
    }

    // ---- 並べ替え（P8：結合セルの事前通知と解除提案） ----

    pub fn open_sort_panel(&mut self) -> Result<(), EditError> {
        self.commit_before_action()?;
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let area = self.selection_area();
        let active = self.active_cell();
        let Some(panel) = doc.read_book(|b| SortPanelState::from_selection(b, sheet, area, active))
        else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        self.sort_panel = Some(panel);
        self.side_panel = Some(SidePanel::Sort);
        Ok(())
    }

    /// 1クリックの昇順・降順並べ替え。分かれる結合があれば、並べずに見せて確かめる（N6）。
    pub fn quick_sort(&mut self, order: sort::Order) -> Result<bool, SortExecError> {
        self.commit_before_action()?;
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let area = self.selection_area();
        let active = self.active_cell();
        let Some(mut panel) =
            doc.read_book(|b| SortPanelState::from_selection(b, sheet, area, active))
        else {
            return Err(sort_while_saving());
        };
        if let Some(first_key) = panel.keys.first_mut() {
            first_key.order = order;
        }
        self.sort_panel = Some(panel);
        self.execute_sort()
    }

    /// 現在の `sort_panel` の設定で並べ替える。結合の値は、範囲のすべての行が持つものとして扱う。
    /// 分かれる結合があれば、並べずに `false` を返す。
    pub fn execute_sort(&mut self) -> Result<bool, SortExecError> {
        self.run_sort(false)
    }

    /// 分かれる結合があっても並べ替える。
    pub fn execute_sort_anyway(&mut self) -> Result<bool, SortExecError> {
        self.run_sort(true)
    }

    fn run_sort(&mut self, anyway: bool) -> Result<bool, SortExecError> {
        self.commit_before_action()?;
        let Some(panel) = self.sort_panel.clone() else { return Ok(false) };
        let sheet = self.doc().active_sheet;
        let (area, keys, options) = (panel.area, &panel.keys, panel.options());
        let merged = self
            .doc()
            .read_book(|b| !b.merges(sheet).intersecting(area).is_empty())
            .ok_or_else(sort_while_saving)?;
        let done = if merged {
            let found = self.doc().read_book(|b| b.sort_breaks(sheet, area, keys, options));
            match found.ok_or_else(sort_while_saving)? {
                Ok(merges) if !merges.is_empty() && !anyway => {
                    if let Some(panel) = &mut self.sort_panel {
                        panel.breaks = Some(SortBreaks {
                            merges,
                            keys: panel.keys.clone(),
                            has_header: panel.has_header,
                            case_sensitive: panel.case_sensitive,
                        });
                    }
                    self.side_panel = Some(SidePanel::Sort);
                    return Ok(false);
                }
                Ok(_) => self.doc_mut().write_book(|b| b.sort_merged(sheet, area, keys, options)),
                Err(error) => Some(Err(error)),
            }
        } else {
            self.doc_mut().write_book(|b| b.sort(sheet, area, keys, options))
        };
        if let Err(error) = done.ok_or_else(sort_while_saving)? {
            // 範囲からはみ出す結合など。範囲を選び直せるように、操作盤を開いておく。
            self.side_panel = Some(SidePanel::Sort);
            self.set_error(error.to_string());
            return Err(error);
        }
        self.hidden_cache.invalidate();
        self.side_panel = None;
        self.sort_panel = None;
        self.set_info("並べ替えました");
        Ok(true)
    }

    // ---- フィルター ----

    /// フィルターのオン・オフを切り替える（Ctrl+Shift+L）。
    pub fn toggle_filter(&mut self) -> Result<bool, EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let has_filter = self.doc().read_book(|b| b.filter(sheet).is_some()).unwrap_or(false);
        if has_filter {
            self.clear_filter()?;
            return Ok(false);
        }
        let area = self.selection_area();
        let Some(res) = self.doc_mut().write_book(|b| {
            let table = b.table_at(sheet, area.first).map(|table| table.filter_area());
            let target = table.unwrap_or_else(|| detect_table_area(b, sheet, area));
            let Some(f) = filter::Filter::new(target) else {
                return Err(EditError::OutOfRange);
            };
            b.set_filter(sheet, Some(f))
        }) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res?;
        self.hidden_cache.invalidate();
        self.set_info("フィルターを設定しました");
        Ok(true)
    }

    pub fn clear_filter(&mut self) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let Some(res) = self.doc_mut().write_book(|b| b.clear_filter(sheet)) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res?;
        self.hidden_cache.invalidate();
        if self.side_panel == Some(SidePanel::Filter) {
            self.side_panel = None;
        }
        self.filter_panel = None;
        Ok(())
    }

    pub fn open_filter_panel(&mut self, column: u32) -> Result<(), EditError> {
        self.commit_before_action()?;
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let Some(panel) = doc.read_book(|b| {
            let f = b.filter(sheet)?;
            if !(f.area().first.column..=f.area().last.column).contains(&column) {
                return None;
            }
            Some(FilterPanelState::from_filter(b, sheet, f, column))
        }) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        let Some(panel) = panel else {
            return Err(EditError::OutOfRange);
        };
        self.filter_panel = Some(panel);
        self.side_panel = Some(SidePanel::Filter);
        Ok(())
    }

    pub fn apply_filter_panel(&mut self) -> Result<(), String> {
        self.commit_before_action().map_err(|e| e.to_string())?;
        let Some(panel) = self.filter_panel.clone() else {
            return Ok(());
        };
        let cond = match panel.build_condition() {
            Ok(c) => c,
            Err(msg) => {
                if let Some(p) = &mut self.filter_panel {
                    p.error = Some(msg.clone());
                }
                return Err(msg);
            }
        };
        let Some(res) =
            self.doc_mut().write_book(|b| b.set_filter_condition(panel.sheet, panel.column, cond))
        else {
            return Err("保存中のため変更できません".to_owned());
        };
        res.map_err(|e| e.to_string())?;
        self.hidden_cache.invalidate();
        self.side_panel = None;
        self.filter_panel = None;
        Ok(())
    }

    pub fn clear_filter_column(&mut self, column: u32) -> Result<(), EditError> {
        self.commit_before_action()?;
        let sheet = self.doc().active_sheet;
        let Some(res) = self.doc_mut().write_book(|b| b.set_filter_condition(sheet, column, None))
        else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        res?;
        self.hidden_cache.invalidate();
        if self.side_panel == Some(SidePanel::Filter) {
            self.side_panel = None;
        }
        self.filter_panel = None;
        Ok(())
    }

    /// ステータスバーに出すフィルター状態。
    pub fn filter_status(&self) -> FilterStatus {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let (has_filter, has_conditions, total_data_rows) = doc
            .read_book(|b| match b.filter(sheet) {
                Some(f) => {
                    let area = f.area();
                    let (used_rows, _) = b.size(sheet);
                    let last = if area.last.row == rust_crisp_sheet_core::address::MAX_ROWS {
                        used_rows.max(area.first.row)
                    } else {
                        area.last.row
                    };
                    let total = last.saturating_sub(area.first.row) as usize;
                    (true, f.has_conditions(), total)
                }
                None => (false, false, 0),
            })
            .unwrap_or((false, false, 0));
        FilterStatus {
            has_filter,
            has_conditions,
            hidden_count: self.hidden_cache.index.len(),
            total_data_rows,
        }
    }

    // ---- 検索と置換 ----

    pub fn open_find(&mut self, replace_mode: bool) -> Result<(), EditError> {
        self.commit_before_action()?;
        self.find_replace.replace_mode = replace_mode;
        self.find_replace.status = None;
        let area = self.selection_area();
        if area.first != area.last || self.find_replace.scope == FindScopeKind::Area {
            self.find_replace.fixed_area = Some(area);
        }
        self.side_panel = Some(SidePanel::FindReplace);
        self.refresh_find();
        Ok(())
    }

    pub fn refresh_find(&mut self) {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let area = self.selection_area();
        let active = self.active_cell();
        if let Some(mut state) = Some(self.find_replace.clone()) {
            let _ = doc.read_book(|b| state.refresh(b, sheet, area, active));
            self.find_replace = state;
        }
    }

    pub fn find_next(&mut self) -> Result<bool, EditError> {
        self.commit_before_action()?;
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let area = self.selection_area();
        let active = self.active_cell();
        let mut state = self.find_replace.clone();
        let found = doc.read_book(|b| state.step_next(b, sheet, area, active)).flatten();
        state.status = None;
        self.find_replace = state;
        if let Some(m) = found {
            self.jump_to(m.sheet, m.at)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn find_prev(&mut self) -> Result<bool, EditError> {
        self.commit_before_action()?;
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let area = self.selection_area();
        let active = self.active_cell();
        let mut state = self.find_replace.clone();
        let found = doc.read_book(|b| state.step_prev(b, sheet, area, active)).flatten();
        state.status = None;
        self.find_replace = state;
        if let Some(m) = found {
            self.jump_to(m.sheet, m.at)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// 現在選択中（または現在一致）のセルを1件置換し、次の一致へ移る。
    pub fn replace_current(&mut self) -> Result<bool, EditError> {
        self.commit_before_action()?;
        if self.find_replace.query.is_empty() {
            return Ok(false);
        }
        let target_sheet = self.doc().active_sheet;
        let target_pos = self.active_cell();
        let query = self.find_replace.query.clone();
        let replacement = self.find_replace.replacement.clone();
        let options = self.find_replace.options;

        let Some(res) = self.doc_mut().write_book(|b| {
            b.replace_cell(target_sheet, target_pos, &query, &replacement, options)
        }) else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        let replaced = res?;
        if replaced {
            self.find_replace.status = Some("1件を置換しました".to_owned());
            let _ = self.find_next();
            Ok(true)
        } else {
            // いまのセルが一致していなければ、まず次の一致へ移る。
            let moved = self.find_next()?;
            if !moved {
                self.find_replace.status = Some("一致するセルがありません".to_owned());
            }
            Ok(false)
        }
    }

    /// すべて置換する。1回の「元に戻す」で戻る。件数を返す。
    pub fn replace_all(&mut self) -> Result<usize, EditError> {
        self.commit_before_action()?;
        if self.find_replace.query.is_empty() {
            return Ok(0);
        }
        let sheet = self.doc().active_sheet;
        let area = self.selection_area();
        let scope = self.find_replace.find_scope(sheet, area);
        let query = self.find_replace.query.clone();
        let replacement = self.find_replace.replacement.clone();
        let options = self.find_replace.options;

        let Some(res) =
            self.doc_mut().write_book(|b| b.replace_all(scope, &query, &replacement, options))
        else {
            return Err(EditError::Engine("保存中のため変更できません".to_owned()));
        };
        let count = res?;
        let msg = if count > 0 {
            format!("{count}件を置換しました")
        } else {
            "置換するセルがありませんでした".to_owned()
        };
        self.find_replace.status = Some(msg.clone());
        self.set_info(msg);
        self.refresh_find();
        Ok(count)
    }

    // ---- コマンド検索用の状態スナップショット ----

    pub fn command_context(&self, is_busy: bool) -> CommandContext {
        let doc = self.doc();
        let sheet = doc.active_sheet;
        let area = self.selection_area();
        let active_cell = self.active_cell();
        let (can_undo, can_redo, has_merge, has_filter, has_filter_conditions, frozen) = doc
            .read_book(|b| {
                let f = b.filter(sheet);
                (
                    b.undo_label().is_some(),
                    b.redo_label().is_some(),
                    !b.merges(sheet).intersecting(area).is_empty(),
                    f.is_some(),
                    f.is_some_and(filter::Filter::has_conditions),
                    b.frozen(sheet),
                )
            })
            .unwrap_or((false, false, false, false, false, Frozen::default()));
        CommandContext {
            can_undo,
            can_redo,
            selection_single: area.first == area.last,
            has_merge_in_selection: has_merge,
            has_filter,
            has_filter_conditions,
            frozen,
            active_cell,
            is_csv: self.doc().csv_style().is_some(),
            has_list: self.active_has_list(),
            is_busy,
        }
    }

    /// 既定の細い実線罫線（自動色）を返す補助。
    pub fn default_thin_border() -> Border {
        Border::new(BorderKind::Thin, None)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rust_crisp_sheet_core::style::{Color, Horizontal, Vertical};
    use rust_crisp_sheet_core::{Value, find};

    use super::*;
    use crate::grid::batch::MoveDir;
    use crate::grid::commands::{CommandId, search_commands};
    use crate::grid::fill::autofill_target;
    use crate::grid::m4::{FilterCondKind, FilterTab, infer_has_header};
    use crate::grid::tsv::parse_tsv;

    fn set_cell(ws: &mut WorkspaceState, r: u32, c: u32, text: &str) {
        ws.jump_to(0, Pos::new(r, c)).unwrap();
        ws.on_input_changed(text.into(), false, false);
        ws.commit_edit().unwrap();
    }

    #[test]
    fn m4_1_revision_tracks_dirty_and_ignores_noop_filter_and_save_race() {
        let mut ws = WorkspaceState::new();
        assert!(!ws.doc().is_dirty());
        let rev0 = ws.doc().current_revision();

        // フィルターがない状態で解除しても版が増えず「変更あり」にならない。
        ws.clear_filter().unwrap();
        assert_eq!(ws.doc().current_revision(), rev0);
        assert!(!ws.doc().is_dirty());

        // 空の StylePatch でも変わらない。
        ws.apply_style_patch(&StylePatch::default()).unwrap();
        assert_eq!(ws.doc().current_revision(), rev0);
        assert!(!ws.doc().is_dirty());

        // 編集→保存開始時の版を控える→保存中にさらに編集→旧版で保存完了すると「変更あり」のまま。
        set_cell(&mut ws, 1, 1, "100");
        let save_started_rev = ws.doc().current_revision();
        set_cell(&mut ws, 1, 2, "200");
        ws.doc_mut().mark_saved_revision(save_started_rev, Some(PathBuf::from("test.xlsx")), 1);
        assert!(ws.doc().is_dirty());

        // 2つ目を元に戻すと保存開始時点の版と一致して「変更なし」に戻る！
        ws.undo().unwrap();
        assert!(!ws.doc().is_dirty());

        // VisibleCache の鍵も版の変化を追う。
        let mut cache = crate::grid::document::VisibleCache::default();
        let doc_id = ws.doc().id;
        ws.doc().read_book(|b| cache.update_from_book(doc_id, 0, b, 1..=5, 1..=5)).unwrap();
        assert_eq!(cache.revision, save_started_rev);
    }

    #[test]
    fn m4_2_style_merge_freeze_and_hidden_row_navigation() {
        let mut ws = WorkspaceState::new();
        set_cell(&mut ws, 1, 1, "タイトル");
        set_cell(&mut ws, 2, 1, "A");
        set_cell(&mut ws, 3, 1, "B");
        set_cell(&mut ws, 4, 1, "C");

        // 書式変更は 1回の操作で元に戻せる。
        ws.jump_to(0, Pos::new(1, 1)).unwrap();
        ws.apply_style_patch(&StylePatch {
            bold: Some(true),
            italic: Some(true),
            underline: Some(true),
            strikethrough: Some(true),
            text_color: Some(Some(Color::new(0, 104, 214))),
            fill: Some(Some(Color::new(254, 243, 199))),
            horizontal: Some(Horizontal::Center),
            vertical: Some(Vertical::Center),
            wrap: Some(true),
            indent: Some(2),
            ..Default::default()
        })
        .unwrap();
        let st = ws.active_style();
        assert!(st.bold && st.italic && st.underline && st.strikethrough && st.wrap);
        assert_eq!(st.indent, 2);
        ws.undo().unwrap();
        assert!(!ws.active_style().bold);

        // 結合セルの選択・移動・編集は左上セルとして扱う。
        ws.select_cell(Pos::new(1, 1), false);
        ws.select_cell(Pos::new(1, 3), true);
        ws.confirm_merge_cells(false).unwrap();
        ws.select_cell(Pos::new(1, 2), false);
        assert_eq!(ws.selection_area(), Area { first: Pos::new(1, 1), last: Pos::new(1, 3) });
        assert_eq!(ws.active_cell(), Pos::new(1, 1));
        ws.move_arrow(MoveDir::Right, false, false);
        assert_eq!(ws.active_cell(), Pos::new(1, 4));

        // 枠の固定と解除も履歴に乗る。
        ws.jump_to(0, Pos::new(2, 2)).unwrap();
        ws.freeze_at_active().unwrap();
        assert_eq!(ws.current_frozen(), Frozen::new(1, 1));
        ws.undo().unwrap();
        assert_eq!(ws.current_frozen(), Frozen::default());

        // フィルターで隠れた行を矢印キーで飛ばす。
        ws.select_cell(Pos::new(2, 1), false);
        ws.select_cell(Pos::new(4, 1), true);
        ws.toggle_filter().unwrap();
        ws.open_filter_panel(1).unwrap();
        ws.filter_panel.as_mut().unwrap().toggle_value("B");
        ws.apply_filter_panel().unwrap();
        ws.ensure_hidden_rows_sync();
        assert!(ws.hidden_index().contains(3));

        ws.jump_to(0, Pos::new(2, 1)).unwrap();
        ws.move_arrow(MoveDir::Down, false, false);
        assert_eq!(ws.active_cell(), Pos::new(4, 1));
        ws.move_arrow(MoveDir::Up, false, false);
        assert_eq!(ws.active_cell(), Pos::new(2, 1));
    }

    #[test]
    fn m4_3_command_palette_and_commit_before_action_during_ime() {
        let mut ws = WorkspaceState::new();
        // 日本語変換中にコマンドを実行すると、先に確定してからコマンドが動く。
        ws.on_input_changed("見出し".into(), true, false);
        assert!(ws.is_composing());
        ws.toggle_bold().unwrap();
        assert!(!ws.is_editing());
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(),
            Value::Text("見出し".into())
        );
        assert!(ws.active_style().bold);

        // コマンド検索が現在状態に応じた使えない理由を返す。
        let ctx = ws.command_context(false);
        assert!(ctx.can_undo);
        let unfreeze = search_commands("わくのこていかいじょ", &ctx);
        assert_eq!(unfreeze[0].entry.id, CommandId::Unfreeze);
        assert!(unfreeze[0].disabled_reason.is_some());
    }

    #[test]
    fn m4_4_sort_header_inference_merge_warning_and_merge_confirmation() {
        let mut ws = WorkspaceState::new();
        set_cell(&mut ws, 1, 1, "部署");
        set_cell(&mut ws, 1, 2, "売上");
        set_cell(&mut ws, 2, 1, "営業");
        set_cell(&mut ws, 2, 2, "300");
        set_cell(&mut ws, 3, 1, "開発");
        set_cell(&mut ws, 3, 2, "100");
        set_cell(&mut ws, 4, 1, "営業");
        set_cell(&mut ws, 4, 2, "200");

        let area = Area { first: Pos::new(1, 1), last: Pos::new(4, 2) };
        assert!(ws.doc().read_book(|b| infer_has_header(b, 0, area)).unwrap());

        // 結合を頼むと、消えるセルの個数を数えた確認状態を作る（P8）。
        ws.select_cell(Pos::new(2, 1), false);
        ws.select_cell(Pos::new(2, 2), true);
        ws.request_merge().unwrap();
        assert_eq!(ws.merge_prompt.as_ref().unwrap().values_to_clear, 1);

        // 確認なしで結合しようとすると HasValues { count: 1 } で断る。
        assert_eq!(ws.confirm_merge_cells(false), Err(MergeCellsError::HasValues { count: 1 }));
        // 確認後に消去して結合（1回の元に戻すで戻る）。
        ws.confirm_merge_cells(true).unwrap();

        // 横だけの結合は行と一緒に動くので、確かめずに並べる（N6）。
        ws.select_cell(Pos::new(1, 1), false);
        ws.select_cell(Pos::new(4, 2), true);
        let sorted = ws.quick_sort(sort::Order::Ascending).unwrap();
        assert!(sorted);
        assert!(ws.sort_panel.is_none());
        let merged =
            |ws: &WorkspaceState| ws.doc().read_book(|b| b.merges(0).all().to_vec()).unwrap();
        assert_eq!(merged(&ws), [Area { first: Pos::new(2, 1), last: Pos::new(2, 2) }]);
        ws.undo().unwrap();
        ws.unmerge_selection().unwrap();
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(),
            Value::Text("部署".into())
        );

        // 複数列の並べ替え（部署昇順 → 売上降順）。
        set_cell(&mut ws, 2, 1, "営業");
        set_cell(&mut ws, 2, 2, "100");
        set_cell(&mut ws, 3, 1, "営業");
        set_cell(&mut ws, 3, 2, "500");
        set_cell(&mut ws, 4, 1, "開発");
        set_cell(&mut ws, 4, 2, "200");
        ws.select_cell(Pos::new(1, 1), false);
        ws.select_cell(Pos::new(4, 2), true);
        ws.open_sort_panel().unwrap();
        let panel = ws.sort_panel.as_mut().unwrap();
        panel.keys = vec![
            sort::Key { column: 1, order: sort::Order::Ascending },
            sort::Key { column: 2, order: sort::Order::Descending },
        ];
        ws.execute_sort().unwrap();
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(2, 2))).unwrap(),
            Value::Number(500.)
        );
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(3, 2))).unwrap(),
            Value::Number(100.)
        );
    }

    #[test]
    fn m4_5_filter_values_search_conditions_and_status() {
        let mut ws = WorkspaceState::new();
        set_cell(&mut ws, 1, 1, "品目");
        set_cell(&mut ws, 1, 2, "価格");
        set_cell(&mut ws, 2, 1, "りんご");
        set_cell(&mut ws, 2, 2, "100");
        set_cell(&mut ws, 3, 1, "みかん");
        set_cell(&mut ws, 3, 2, "300");
        set_cell(&mut ws, 4, 1, "ぶどう");
        set_cell(&mut ws, 4, 2, "500");

        ws.jump_to(0, Pos::new(1, 1)).unwrap();
        assert!(ws.toggle_filter().unwrap());

        // 値の一覧の検索と絞り込み。
        ws.open_filter_panel(1).unwrap();
        let panel = ws.filter_panel.as_mut().unwrap();
        panel.search = "りん".into();
        assert_eq!(panel.visible_values().len(), 1);
        panel.toggle_select_all_visible(); // 「りんご」だけ外す
        ws.apply_filter_panel().unwrap();
        ws.ensure_hidden_rows_sync();
        assert!(ws.hidden_index().contains(2));
        assert_eq!(ws.filter_status().hidden_count, 1);

        // 数値条件（300より大きい → 500 のみ残る）。
        ws.clear_filter_column(1).unwrap();
        ws.open_filter_panel(2).unwrap();
        let panel = ws.filter_panel.as_mut().unwrap();
        panel.tab = FilterTab::Condition;
        panel.cond_kind = FilterCondKind::Number;
        panel.num_op = filter::NumberOp::Greater;
        panel.num_val = "300".into();
        ws.apply_filter_panel().unwrap();
        ws.ensure_hidden_rows_sync();
        assert!(ws.hidden_index().contains(2) && ws.hidden_index().contains(3));
        assert!(!ws.hidden_index().contains(4));

        // 解除すると隠れ行が 0 になる。
        ws.clear_filter().unwrap();
        ws.ensure_hidden_rows_sync();
        assert!(ws.hidden_index().is_empty());
        assert!(!ws.filter_status().has_filter);
    }

    #[test]
    fn m4_6_find_and_replace_across_sheets_and_single_undo() {
        let mut ws = WorkspaceState::new();
        set_cell(&mut ws, 1, 1, "Apple");
        set_cell(&mut ws, 2, 1, "apple pie");
        ws.add_sheet().unwrap();
        ws.jump_to(1, Pos::new(1, 1)).unwrap();
        ws.on_input_changed("APPLE".into(), false, false);
        ws.commit_edit().unwrap();
        ws.switch_sheet(0).unwrap();
        ws.select_cell(Pos::new(1, 1), false);

        ws.open_find(true).unwrap();
        ws.find_replace.scope = FindScopeKind::Book;
        ws.find_replace.query = "apple".into();
        ws.find_replace.replacement = "orange".into();
        ws.refresh_find();
        assert_eq!(ws.find_replace.matches.len(), 3);
        assert_eq!(ws.find_replace.count_label(), "1 / 3 件");

        // 次へ・前へ（シートまたぎも含む）。
        assert!(ws.find_next().unwrap());
        assert_eq!((ws.doc().active_sheet, ws.active_cell()), (0, Pos::new(2, 1)));
        assert!(ws.find_next().unwrap());
        assert_eq!((ws.doc().active_sheet, ws.active_cell()), (1, Pos::new(1, 1)));
        assert!(ws.find_prev().unwrap());
        assert_eq!((ws.doc().active_sheet, ws.active_cell()), (0, Pos::new(2, 1)));

        // ワイルドカード＋大文字小文字区別。
        ws.find_replace.options = find::Options {
            case_sensitive: true,
            whole_cell: true,
            wildcard: true,
            ..Default::default()
        };
        ws.find_replace.query = "A*e".into();
        ws.refresh_find();
        assert_eq!(ws.find_replace.matches.len(), 1);

        // すべて置換（複数シートにわたっても1回の元に戻すで戻る）。
        ws.find_replace.options = find::Options::default();
        ws.find_replace.query = "apple".into();
        let replaced = ws.replace_all().unwrap();
        assert_eq!(replaced, 3);
        assert_eq!(
            ws.doc().read_book(|b| b.value(1, Pos::new(1, 1))).unwrap(),
            Value::Text("orange".into())
        );

        ws.undo().unwrap();
        assert_eq!(
            ws.doc().read_book(|b| b.value(1, Pos::new(1, 1))).unwrap(),
            Value::Text("APPLE".into())
        );
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(),
            Value::Text("Apple".into())
        );
    }

    #[test]
    fn m4_7_filtered_copy_paste_fill_and_clear_skip_hidden_rows() {
        let mut ws = WorkspaceState::new();
        set_cell(&mut ws, 1, 1, "種別");
        set_cell(&mut ws, 1, 2, "値");
        set_cell(&mut ws, 2, 1, "A");
        set_cell(&mut ws, 2, 2, "10");
        set_cell(&mut ws, 3, 1, "B");
        set_cell(&mut ws, 3, 2, "999"); // フィルターで隠す
        set_cell(&mut ws, 4, 1, "A");
        set_cell(&mut ws, 4, 2, "20");
        set_cell(&mut ws, 5, 1, "B");
        set_cell(&mut ws, 5, 2, "888"); // フィルターで隠す
        set_cell(&mut ws, 6, 1, "A");
        set_cell(&mut ws, 6, 2, "30");

        // 種別="A" のみ表示（3行目・5行目を隠す）。
        ws.jump_to(0, Pos::new(1, 1)).unwrap();
        ws.toggle_filter().unwrap();
        ws.open_filter_panel(1).unwrap();
        ws.filter_panel.as_mut().unwrap().toggle_value("B");
        ws.apply_filter_panel().unwrap();
        ws.ensure_hidden_rows_sync();
        assert!(ws.hidden_index().contains(3) && ws.hidden_index().contains(5));

        // 1. コピー：B2:B6 をコピーすると見えている 10, 20, 30 の3行だけになる。
        ws.select_cell(Pos::new(2, 2), false);
        ws.select_cell(Pos::new(6, 2), true);
        let copied = ws.copy(false).unwrap();
        assert_eq!(parse_tsv(&copied), vec![vec!["10"], vec!["20"], vec!["30"]]);

        // 2. 貼り付け：C2 に貼ると 2, 4, 6 行目に貼られ、隠れた 3, 5 行目は空のまま！
        ws.jump_to(0, Pos::new(2, 3)).unwrap();
        ws.paste_text(&copied).unwrap();
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 3))).unwrap(), Value::Number(10.));
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(3, 3))).unwrap(), Value::Empty);
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(4, 3))).unwrap(), Value::Number(20.));
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(5, 3))).unwrap(), Value::Empty);
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(6, 3))).unwrap(), Value::Number(30.));

        // 3. 下へフィル：B2:B6 に Ctrl+D すると 4, 6 行目が 10 になり、隠れた 3, 5 行目は 999, 888 のまま！
        ws.select_cell(Pos::new(2, 2), false);
        ws.select_cell(Pos::new(6, 2), true);
        ws.fill_down().unwrap();
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(3, 2))).unwrap(),
            Value::Number(999.)
        );
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(4, 2))).unwrap(), Value::Number(10.));
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(5, 2))).unwrap(),
            Value::Number(888.)
        );
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(6, 2))).unwrap(), Value::Number(10.));

        // 4. オートフィル：C2:C4 (10, 20) を C6 まで伸ばすと C6=30 になり、C5（隠れ行）は触らない。
        let src = Area { first: Pos::new(2, 3), last: Pos::new(4, 3) };
        let dst = autofill_target(src, Pos::new(6, 3));
        ws.autofill(src, dst).unwrap();
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(5, 3))).unwrap(), Value::Empty);
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(6, 3))).unwrap(), Value::Number(30.));

        // 5. 消去：B2:B6 を消去すると見えている 2, 4, 6 行目だけが消え、隠れた 3, 5 行目は 999, 888 のまま！
        ws.select_cell(Pos::new(2, 2), false);
        ws.select_cell(Pos::new(6, 2), true);
        ws.clear_selection().unwrap();
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 2))).unwrap(), Value::Empty);
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(3, 2))).unwrap(),
            Value::Number(999.)
        );
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(4, 2))).unwrap(), Value::Empty);
        assert_eq!(
            ws.doc().read_book(|b| b.value(0, Pos::new(5, 2))).unwrap(),
            Value::Number(888.)
        );
        assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(6, 2))).unwrap(), Value::Empty);
    }

    #[test]
    fn sorting_shows_the_merges_that_would_split() {
        let mut ws = WorkspaceState::new();
        for (row, name, count) in [(1, "b", "1"), (2, "", "4"), (3, "a", "2"), (4, "", "3")] {
            set_cell(&mut ws, row, 1, name);
            set_cell(&mut ws, row, 2, count);
        }
        for first in [1, 3] {
            ws.select_cell(Pos::new(first, 1), false);
            ws.select_cell(Pos::new(first + 1, 1), true);
            ws.confirm_merge_cells(false).unwrap();
        }
        let column = |ws: &WorkspaceState, column| -> Vec<String> {
            let shown = |b: &rust_crisp_sheet_core::Book, row| {
                b.value(0, Pos::new(row, column)).to_string()
            };
            ws.doc().read_book(|b| (1..=4).map(|row| shown(b, row)).collect()).unwrap()
        };
        let whole = |ws: &mut WorkspaceState, active| {
            ws.select_cell(Pos::new(1, active), false);
            ws.select_cell(Pos::new(4, 3 - active), true);
        };
        // 結合の列で並べると、まとまったまま動く。
        whole(&mut ws, 1);
        assert!(ws.quick_sort(sort::Order::Ascending).unwrap());
        assert_eq!(column(&ws, 1), ["a", "", "b", ""]);
        assert_eq!(column(&ws, 2), ["2", "3", "1", "4"]);
        ws.undo().unwrap();

        // 数の列で並べると「b」が分かれる。先に見せて、確かめてから並べる。
        whole(&mut ws, 2);
        assert!(!ws.quick_sort(sort::Order::Ascending).unwrap());
        assert_eq!(column(&ws, 2), ["1", "4", "2", "3"]);
        let panel = ws.sort_panel.as_mut().unwrap();
        assert_eq!(panel.broken_merges(), [Area { first: Pos::new(1, 1), last: Pos::new(2, 1) }]);
        panel.toggle_order(0);
        assert!(panel.broken_merges().is_empty());
        panel.toggle_order(0);
        assert!(ws.execute_sort_anyway().unwrap());
        assert_eq!(column(&ws, 1), ["b", "a", "", "b"]);
        assert_eq!(column(&ws, 2), ["1", "2", "3", "4"]);
        ws.undo().unwrap();
        assert_eq!(column(&ws, 1), ["b", "", "a", ""]);
        assert_eq!(ws.doc().read_book(|b| b.merges(0).all().len()).unwrap(), 2);
    }
}
