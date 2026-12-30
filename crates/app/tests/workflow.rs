//! GPUI に依存しない操作の流れの結合テスト（打ち始め→変換→確定→移動、貼り付け、フィル、複数ブック）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use rust_crisp_sheet::files::{self, SaveConsent, SaveOutcome};
use rust_crisp_sheet::grid::batch::{MoveDir, PasteBuilder, PasteControl};
use rust_crisp_sheet::grid::fill::autofill_target;
use rust_crisp_sheet::grid::state::{
    CloseAction, ClosePlan, CloseTarget, EditKey, EditKeyOutcome, EditOrigin, SummaryState,
    WorkspaceState,
};
use rust_crisp_sheet::grid::tsv::{encode_tsv, parse_tsv};
use rust_crisp_sheet_core::address::{Axis, MAX_COLUMNS, MAX_ROWS, Pos};
use rust_crisp_sheet_core::{Area, ErrorKind, Value};
use rust_crisp_sheet_io::csv::CsvChoice;
use rust_crisp_sheet_io::{Document as FileDocument, Watch};

#[test]
fn japanese_ime_flow_keeps_first_char_and_ignores_composing_keys() {
    let mut ws = WorkspaceState::new();
    ws.on_input_changed("う".into(), true, false);
    assert!(ws.is_editing());
    assert!(ws.is_composing());
    assert_eq!(ws.editing.as_ref().unwrap().text, "う");

    for key in [
        EditKey::Enter { shift: false },
        EditKey::Escape,
        EditKey::Tab { shift: false },
        EditKey::Arrow(MoveDir::Right),
        EditKey::Arrow(MoveDir::Down),
    ] {
        assert_eq!(ws.handle_edit_key(key), EditKeyOutcome::IgnoredByIme);
        assert!(ws.is_editing());
        assert_eq!(ws.active_cell(), Pos::new(1, 1));
    }

    ws.on_input_changed("売上".into(), false, false);
    assert!(ws.is_editing());
    assert!(!ws.is_composing());
    assert_eq!(ws.handle_edit_key(EditKey::Enter { shift: false }), EditKeyOutcome::Committed);
    assert!(!ws.is_editing());
    assert_eq!(ws.active_cell(), Pos::new(2, 1));
    assert_eq!(
        ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(),
        Value::Text("売上".into())
    );
}

#[test]
fn arrows_while_editing_and_invalid_formula_recovery() {
    let mut ws = WorkspaceState::new();
    ws.on_input_changed("100".into(), false, false);
    // 左右は文字の中を動く。上下は、1行なら確定して移り、複数行なら行の間を動く。
    assert_eq!(ws.handle_edit_key(EditKey::Arrow(MoveDir::Right)), EditKeyOutcome::PassToInput);
    ws.on_input_changed("1\n2".into(), false, false);
    assert_eq!(ws.handle_edit_key(EditKey::Arrow(MoveDir::Down)), EditKeyOutcome::PassToInput);
    ws.on_input_changed("100".into(), false, false);
    assert_eq!(ws.handle_edit_key(EditKey::Arrow(MoveDir::Down)), EditKeyOutcome::Committed);
    assert_eq!(ws.active_cell(), Pos::new(2, 1));
    ws.jump_to(0, Pos::new(1, 2)).unwrap();

    let initial = ws.start_edit(EditOrigin::InCell);
    assert_eq!(initial.as_deref(), Some(""));
    ws.on_input_changed("=A1+".into(), false, false);
    assert_eq!(ws.handle_edit_key(EditKey::Arrow(MoveDir::Left)), EditKeyOutcome::PassToInput);
    assert_eq!(ws.handle_edit_key(EditKey::Enter { shift: false }), EditKeyOutcome::InvalidFormula);
    assert!(ws.is_editing());
    assert!(ws.editing.as_ref().unwrap().error.is_some());

    ws.on_input_changed("=A1+50".into(), false, false);
    assert_eq!(ws.handle_edit_key(EditKey::Enter { shift: false }), EditKeyOutcome::Committed);
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(1, 2))).unwrap(), Value::Number(150.));
}

#[test]
fn excel_navigation_copy_paste_fill_and_single_undo() {
    let mut ws = WorkspaceState::new();
    let raw =
        encode_tsv(&[vec!["10".into(), "a\tb".into()], vec!["20".into(), "line1\nline2".into()]]);
    ws.paste_text(&format!("{raw}\r\n")).unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(), Value::Number(10.));
    assert_eq!(
        ws.doc().read_book(|b| b.value(0, Pos::new(1, 2))).unwrap(),
        Value::Text("a\tb".into())
    );
    assert_eq!(
        ws.doc().read_book(|b| b.value(0, Pos::new(2, 2))).unwrap(),
        Value::Text("line1\nline2".into())
    );

    ws.undo().unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(), Value::Empty);
    ws.redo().unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 1))).unwrap(), Value::Number(20.));

    ws.jump_to(0, Pos::new(1, 3)).unwrap();
    ws.on_input_changed("=A1*2".into(), false, false);
    ws.commit_edit().unwrap();
    let tsv = ws.copy(false).unwrap();
    assert_eq!(parse_tsv(&tsv), vec![vec!["20".to_owned()]]);
    ws.jump_to(0, Pos::new(2, 3)).unwrap();
    ws.paste_text(&tsv).unwrap();
    assert_eq!(
        ws.doc().read_book(|b| b.formula(0, Pos::new(2, 3))).unwrap().as_deref(),
        Some("=A2*2")
    );
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 3))).unwrap(), Value::Number(40.));

    let cut_tsv = ws.copy(true).unwrap();
    ws.jump_to(0, Pos::new(2, 4)).unwrap();
    ws.paste_text(&cut_tsv).unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 3))).unwrap(), Value::Empty);
    assert_eq!(
        ws.doc().read_book(|b| b.formula(0, Pos::new(2, 4))).unwrap().as_deref(),
        Some("=A2*2")
    );
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 4))).unwrap(), Value::Number(40.));
    ws.undo().unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 3))).unwrap(), Value::Number(40.));
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 4))).unwrap(), Value::Empty);

    let src = Area { first: Pos::new(1, 1), last: Pos::new(2, 1) };
    let dst = autofill_target(src, Pos::new(4, 1));
    ws.autofill(src, dst).unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(3, 1))).unwrap(), Value::Number(30.));
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(4, 1))).unwrap(), Value::Number(40.));
    ws.undo().unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(3, 1))).unwrap(), Value::Empty);
}

#[test]
fn rows_columns_sheets_error_explanation_and_summary() {
    let mut ws = WorkspaceState::new();
    ws.on_input_changed("10".into(), false, false);
    ws.commit_edit().unwrap();
    ws.jump_to(0, Pos::new(2, 1)).unwrap();
    ws.on_input_changed("0".into(), false, false);
    ws.commit_edit().unwrap();
    ws.jump_to(0, Pos::new(3, 1)).unwrap();
    ws.on_input_changed("=A1/A2".into(), false, false);
    ws.commit_edit().unwrap();

    let exp = ws.active_error().expect("エラーの説明が返る");
    assert_eq!(exp.kind, ErrorKind::Div);
    assert!(exp.causes.iter().any(|c| c.contains("A2")));

    ws.select_all(Pos::new(1, 1));
    assert_eq!(ws.active_cell(), Pos::new(1, 1));
    let summary = ws.refresh_summary_sync();
    assert_eq!(summary.numeric_count, 2);
    assert_eq!(summary.count, 3);
    assert_eq!(summary.sum, Some(10.));
    assert_eq!(summary.average, Some(5.));
    assert!(matches!(ws.summary_state, SummaryState::Ready(_)));

    ws.jump_to(0, Pos::new(1, 1)).unwrap();
    ws.insert_lines(Axis::Rows).unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(2, 1))).unwrap(), Value::Number(10.));
    ws.delete_lines(Axis::Rows).unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(1, 1))).unwrap(), Value::Number(10.));

    let s2 = ws.add_sheet().unwrap();
    ws.rename_sheet(s2, "集計").unwrap();
    ws.move_sheet(s2, 0).unwrap();
    let names: Vec<String> =
        ws.doc().read_book(|b| b.sheet_names().map(str::to_owned).collect()).unwrap();
    assert_eq!(names, vec!["集計", "Sheet1"]);
    ws.delete_sheet(0).unwrap();
    assert_eq!(ws.doc().sheets.len(), 1);
}

#[test]
fn large_paste_saves_to_xlsx_and_reopens() {
    let mut ws = WorkspaceState::new();
    let mut tsv = String::new();
    for r in 1..=3_000 {
        tsv.push_str(&format!("{r}\t{}\r\n", r * 2));
    }
    let ctrl = Arc::new(PasteControl::default());
    let builder = PasteBuilder::new(&tsv, Pos::new(1, 1), BTreeMap::new(), ctrl.clone()).unwrap();
    let (writes, area) = builder.finish_all().unwrap();
    ws.apply_cells_batch(0, "貼り付け", writes, area).unwrap();
    assert_eq!(
        ws.doc().read_book(|b| b.value(0, Pos::new(3_000, 2))).unwrap(),
        Value::Number(6_000.)
    );

    ws.move_ctrl_end(false);
    assert_eq!(ws.active_cell(), Pos::new(3_000, 2));
    ws.move_home(false, true);
    assert_eq!(ws.active_cell(), Pos::new(1, 1));

    ws.select_all(Pos::new(1, 1));
    assert_eq!(
        ws.selection_area(),
        Area { first: Pos::new(1, 1), last: Pos::new(MAX_ROWS, MAX_COLUMNS) }
    );
    ws.clear_selection().unwrap();
    assert_eq!(ws.doc().read_book(|b| b.value(0, Pos::new(3_000, 2))).unwrap(), Value::Empty);
    ws.undo().unwrap();
    assert_eq!(
        ws.doc().read_book(|b| b.value(0, Pos::new(3_000, 2))).unwrap(),
        Value::Number(6_000.)
    );

    let watch = Watch::default();
    let folder = std::env::temp_dir().join(format!("te-workflow-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("memo.xlsx");
    let shared = ws.doc().shared_file();
    let saved = files::save(&mut shared.lock().unwrap(), &path, 0, &SaveConsent::default(), &watch)
        .unwrap();
    let SaveOutcome::Saved(revision) = saved else { panic!("失うものはないはず") };
    ws.doc_mut().mark_saved_revision(revision, Some(path.clone()), 1);
    assert!(!ws.doc().is_dirty());

    let mut other = WorkspaceState::new();
    other.open_book(FileDocument::open(&path, CsvChoice::default(), &watch).unwrap()).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(other.docs.len(), 1);
    assert_eq!(other.doc().title, "memo.xlsx");
    assert!(!other.doc().is_dirty());
    assert_eq!(
        other.doc().read_book(|b| b.value(0, Pos::new(3_000, 2))).unwrap(),
        Value::Number(6_000.)
    );
}

#[test]
fn uncommitted_edit_and_multi_book_close_workflow() {
    let mut ws = WorkspaceState::new();
    let id1 = ws.doc().id;
    // 未確定の入力があるまま新しいブックを開くと、1冊目の入力は消えずに確定する。
    ws.on_input_changed("77".into(), false, false);
    ws.new_book().unwrap();
    let id2 = ws.doc().id;
    ws.on_input_changed("88".into(), false, false);
    // 窓を閉じる前に確定すると2冊とも変更ありになる。
    ws.commit_before_action().unwrap();
    assert!(ws.is_doc_dirty_by_id(id1) && ws.is_doc_dirty_by_id(id2));

    let mut plan = ClosePlan::for_target(&ws, CloseTarget::Window);
    assert_eq!(plan.next_action(&ws), CloseAction::SaveBook(id1));
    let i1 = ws.doc_index_by_id(id1).unwrap();
    ws.docs[i1].mark_saved(Some(PathBuf::from("one.xlsx")), 1);
    plan.on_saved(id1);
    assert_eq!(plan.next_action(&ws), CloseAction::SaveBook(id2));
    let i2 = ws.doc_index_by_id(id2).unwrap();
    ws.docs[i2].mark_saved(Some(PathBuf::from("two.xlsx")), 1);
    plan.on_saved(id2);
    assert_eq!(plan.next_action(&ws), CloseAction::Finish(CloseTarget::Window));
}
