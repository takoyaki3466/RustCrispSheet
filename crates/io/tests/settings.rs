//! 書式・寸法・結合・フィルター・枠の固定・条件付き書式・入力規則の往復。

mod common;

use std::io::Cursor;

use common::{part, sample, sample_with};
use rust_crisp_sheet_core::condition::{
    self, Average, ColorScale, ColorStop, Compare, Condition, DataBar, Format, Rank, RuleKind,
    TextMatch, Threshold,
};
use rust_crisp_sheet_core::filter::{self, Filter, Join, NumberOp, TextOp};
use rust_crisp_sheet_core::style::{Border, BorderKind, Color, Horizontal, StylePatch, Vertical};
use rust_crisp_sheet_core::validation::{Kind, ListSource, Message, Rule, Severity};
use rust_crisp_sheet_core::{Area, Axis, Book, Frozen, Pos, Value};
use rust_crisp_sheet_io::Watch;
use rust_crisp_sheet_io::xlsx::{Opened, Template, open, save};

const SHEET: &str = "xl/worksheets/sheet1.xml";

fn at(text: &str) -> Pos {
    Area::parse(text).unwrap().first
}

fn area(text: &str) -> Area {
    Area::parse(text).unwrap()
}

fn load(bytes: Vec<u8>) -> Opened {
    open(bytes.into(), &Watch::default()).unwrap()
}

fn write(opened: &Opened) -> Vec<u8> {
    let out = Cursor::new(Vec::new());
    save(&opened.book, &opened.template, out, &Watch::default()).unwrap().into_inner()
}

fn fresh() -> Opened {
    let book = Book::new();
    let template = Template::blank(book.first_names()).unwrap();
    Opened { book, template, notes: Vec::new() }
}

/// 比べるための、設定の書き出し。並び順に意味のないものは、そろえる。
fn settings(book: &Book) -> Vec<String> {
    let mut lines = Vec::new();
    for sheet in 0..book.sheet_names().count() {
        let extras = book.extras(sheet);
        let mut add = |name: &str, text: String| lines.push(format!("{sheet} {name} {text}"));
        let sizes = extras.sizes();
        add("usual", format!("{} {}", sizes.default_width(), sizes.default_height()));
        for line in 1..=20 {
            add("width", format!("{line} {}", sizes.kept_width(line)));
            let height = sizes.row_height(line);
            add("height", format!("{line} {height} {}", sizes.is_manual_row(line)));
            for column in 1..=12 {
                let place = Pos::new(line, column);
                add("look", format!("{place} {:?}", extras.style().get(place)));
            }
        }
        add("far", format!("{:?}", extras.style().get(Pos::new(900, 900))));
        add("hidden", format!("{:?} {:?}", sizes.hidden_columns(), book.hidden_rows(sheet)));
        let mut merges = extras.merges().all().to_vec();
        merges.sort_by_key(|area| area.first);
        add("merges", format!("{merges:?}"));
        add("frozen", format!("{:?}", extras.frozen()));
        add("filter", format!("{:?}", extras.filter()));
        let mut rules: Vec<String> =
            extras.conditions().iter().map(|rule| format!("{rule:?}")).collect();
        rules.sort();
        rules.iter().for_each(|rule| add("condition", rule.clone()));
        let entries = extras.validations().entries();
        let mut rules: Vec<String> = entries.iter().map(|entry| format!("{entry:?}")).collect();
        rules.sort();
        rules.iter().for_each(|rule| add("validation", rule.clone()));
    }
    lines
}

#[track_caller]
fn assert_same(left: &Book, right: &Book, about: &str) {
    let (left, right) = (settings(left), settings(right));
    let only = |a: &[String], b: &[String]| -> Vec<String> {
        a.iter().filter(|line| !b.contains(line)).take(8).cloned().collect()
    };
    assert!(
        left == right,
        "{about}\n書いた後：{:#?}\n書く前：{:#?}",
        only(&left, &right),
        only(&right, &left)
    );
}

/// 保存して開き直しても同じで、もう一度保存しても増えないことを確かめる。
#[track_caller]
fn round_trip(opened: &Opened) -> Vec<u8> {
    let bytes = write(opened);
    let mut again = load(bytes.clone());
    assert_same(&again.book, &opened.book, "1回目");
    again.book.type_text(0, at("Z99"), "x").unwrap();
    let twice = write(&again);
    assert_same(&load(twice.clone()).book, &opened.book, "2回目");
    for name in [SHEET, "xl/styles.xml"] {
        let grown = part(&twice, name).len() as i64 - part(&bytes, name).len() as i64;
        assert!(grown < 200, "{name} が {grown} 文字増えた");
    }
    bytes
}

fn patches() -> Vec<StylePatch> {
    let red = Color::new(200, 30, 40);
    vec![
        StylePatch { bold: Some(true), text_color: Some(Some(red)), ..Default::default() },
        StylePatch { fill: Some(Some(Color::new(255, 240, 200))), ..Default::default() },
        StylePatch { fill: Some(None), bold: Some(false), ..Default::default() },
        StylePatch {
            font_name: Some("メイリオ".into()),
            font_size: Some(14.5),
            italic: Some(true),
            underline: Some(true),
            strikethrough: Some(true),
            ..Default::default()
        },
        StylePatch {
            horizontal: Some(Horizontal::Right),
            vertical: Some(Vertical::Center),
            wrap: Some(true),
            indent: Some(2),
            ..Default::default()
        },
        StylePatch {
            border_top: Some(Border::new(BorderKind::Double, None)),
            border_left: Some(Border::new(BorderKind::Dashed, Some(red))),
            ..Default::default()
        },
    ]
}

fn conditions() -> Vec<RuleKind> {
    let green = condition::Color { r: 0, g: 128, b: 64 };
    let format = Format { text: Some(green), bold: Some(true), ..Default::default() };
    let fill = Format { fill: Some(green), strike: Some(true), ..Default::default() };
    let stop = |threshold, r| ColorStop { threshold, color: condition::Color { r, g: 9, b: 7 } };
    let mut kinds: Vec<RuleKind> = [
        Condition::Compare { op: Compare::GreaterThan, first: 1.5, second: None },
        Condition::Compare { op: Compare::NotBetween, first: -3., second: Some(1e10) },
        Condition::Text { op: TextMatch::Contains, query: "a\"<&*?".into() },
        Condition::Text { op: TextMatch::NotContains, query: "字".into() },
        Condition::Text { op: TextMatch::StartsWith, query: " ".into() },
        Condition::Text { op: TextMatch::EndsWith, query: "z".into() },
        Condition::Blank,
        Condition::NotBlank,
        Condition::Error,
        Condition::NotError,
        Condition::Duplicate,
        Condition::Unique,
        Condition::Rank(Rank { top: false, percent: true, count: 25. }),
        Condition::Rank(Rank { top: true, percent: false, count: 3. }),
        Condition::Average(Average::BelowOrEqual),
        Condition::Average(Average::Above),
        Condition::Formula("=$B2>SUM(C$1:C$9)".into()),
    ]
    .into_iter()
    .map(|condition| RuleKind::Format { condition, format: format.clone() })
    .collect();
    kinds.push(RuleKind::Format { condition: Condition::Blank, format: fill });
    kinds.push(RuleKind::ColorScale(ColorScale {
        min: stop(Threshold::Min, 1),
        mid: None,
        max: stop(Threshold::Number(9.5), 2),
    }));
    kinds.push(RuleKind::ColorScale(ColorScale {
        min: stop(Threshold::Percent(5.), 1),
        mid: Some(stop(Threshold::Percentile(50.), 2)),
        max: stop(Threshold::Max, 3),
    }));
    for (min, max) in [
        (Threshold::Auto, Threshold::Auto),
        (Threshold::Min, Threshold::Max),
        (Threshold::Number(-2.), Threshold::Percent(90.)),
    ] {
        let negative_color = Some(condition::Color { r: 255, g: 0, b: 0 });
        kinds.push(RuleKind::DataBar(DataBar { min, max, color: green, negative_color }));
    }
    kinds
}

fn validations() -> Vec<Rule> {
    let message = |title: &str| Message { title: title.into(), body: "1行目\n<2行目>".into() };
    let list =
        |items: &[&str]| ListSource::Inline(items.iter().map(|item| (*item).to_owned()).collect());
    let between = Compare::Between;
    vec![
        Rule::new(Kind::List(list(&["はい", "いいえ", "a\"b"]))),
        Rule {
            allow_blank: false,
            prompt: Some(message("案内")),
            error: Some(message("誤り")),
            severity: Severity::Warning,
            ..Rule::new(Kind::Integer { op: between, first: -5, second: Some(10) })
        },
        Rule {
            severity: Severity::Info,
            ..Rule::new(Kind::Decimal { op: Compare::LessThan, first: 0.25, second: None })
        },
        Rule::new(Kind::Date { op: Compare::GreaterOrEqual, first: 45_000., second: None }),
        Rule::new(Kind::Time { op: between, first: 0.25, second: Some(0.75) }),
        Rule::new(Kind::TextLength { op: Compare::Equal, first: 4, second: None }),
        Rule::new(Kind::Formula("=ISNUMBER(B2)".into())),
        Rule::new(Kind::List(ListSource::Range { sheet: None, area: area("B2:B6") })),
    ]
}

#[test]
fn the_sample_is_read() {
    let opened = load(sample());
    let extras = opened.book.extras(0);
    assert_eq!(extras.frozen(), Frozen::new(1, 0));
    assert_eq!(extras.merges().all(), [area("F6:G6")]);
    assert_eq!(extras.conditions().len(), 1);
    assert_eq!(extras.validations().entries().len(), 1);
    assert_eq!(extras.sizes().row_height(1), 32.);
    assert!(extras.sizes().is_manual_row(1));
    assert!(extras.sizes().kept_width(1) > 100.);
}

#[test]
fn row_height_kinds_survive() {
    let mut opened = fresh();
    let mut sizes = opened.book.sizes(0).clone();
    let usual = sizes.default_height();
    sizes.set_row_height(2, 44.);
    sizes.fit_row(3, 52.);
    sizes.set_row_height(4, usual);
    sizes.fit_row(5, usual);
    opened.book.set_sizes(0, "高さ", sizes).unwrap();
    let bytes = round_trip(&opened);
    let sheet = part(&bytes, SHEET);
    assert!(sheet.contains("<row r=\"2\" ht=\"33\" customHeight=\"1\"/>"), "{sheet}");
    assert!(sheet.contains("<row r=\"3\" ht=\"39\"/>"), "{sheet}");
    assert!(sheet.contains("<row r=\"4\" ht=\"19.5\" customHeight=\"1\"/>"), "{sheet}");
    assert!(!sheet.contains("<row r=\"5\""), "{sheet}");
    let mut again = load(bytes);
    let sizes = again.book.sizes(0);
    assert_eq!((sizes.row_height(2), sizes.is_manual_row(2)), (44., true));
    assert_eq!((sizes.row_height(3), sizes.is_manual_row(3)), (52., false));
    assert_eq!((sizes.row_height(4), sizes.is_manual_row(4)), (usual, true));
    assert_eq!((sizes.row_height(5), sizes.is_manual_row(5)), (usual, false));

    // 手と自動を切り替えると、customHeight の有無も切り替わる。
    let mut sizes = again.book.sizes(0).clone();
    sizes.load_row(2, 44., false);
    sizes.set_row_height(3, 52.);
    sizes.load_row(4, usual, false);
    again.book.set_sizes(0, "高さ", sizes).unwrap();
    let switched = round_trip(&again);
    let sheet = part(&switched, SHEET);
    assert!(sheet.contains("<row r=\"2\" ht=\"33\"/>"), "{sheet}");
    assert!(sheet.contains("<row r=\"3\" ht=\"39\" customHeight=\"1\"/>"), "{sheet}");
    assert!(!sheet.contains("<row r=\"4\""), "{sheet}");
}

#[test]
fn existing_row_height_attributes_are_kept() {
    let extra = "<row r=\"8\" ht=\"0\" customHeight=\"1\"/>\
        <row r=\"9\" ht=\"18\" customHeight=\"true\"/>\
        <row r=\"10\" ht=\"30\"/></sheetData>";
    let bytes = sample_with(SHEET, "</sheetData>", extra);
    let mut opened = load(bytes);
    // 変更なしの保存でも、そのまま残る。
    let untouched = write(&opened);
    let again = load(untouched);
    let sizes = again.book.sizes(0);
    assert_eq!((sizes.row_height(1), sizes.is_manual_row(1)), (32., true));
    assert_eq!((sizes.row_height(9), sizes.is_manual_row(9)), (24., true));
    assert_eq!((sizes.row_height(10), sizes.is_manual_row(10)), (40., false));
    assert!(again.book.hidden_rows(0).contains(&8));
    assert!(!sizes.is_manual_row(8));

    // 別のセルだけを変えて書き直しても、触っていない行の属性は残る。
    opened.book.type_text(0, at("Z99"), "x").unwrap();
    let saved = write(&opened);
    let sheet = part(&saved, SHEET);
    assert!(sheet.contains("<row r=\"1\" ht=\"24\" customHeight=\"1\">"), "{sheet}");
    assert!(sheet.contains("<row r=\"8\" ht=\"0\" customHeight=\"1\"/>"), "{sheet}");
    assert!(sheet.contains("<row r=\"9\" ht=\"18\" customHeight=\"true\"/>"), "{sheet}");
    assert!(sheet.contains("<row r=\"10\" ht=\"30\"/>"), "{sheet}");
    let mut again = load(saved);
    let sizes = again.book.sizes(0);
    assert_eq!((sizes.row_height(1), sizes.is_manual_row(1)), (32., true));
    assert_eq!((sizes.row_height(9), sizes.is_manual_row(9)), (24., true));
    assert_eq!((sizes.row_height(10), sizes.is_manual_row(10)), (40., false));
    assert!(again.book.hidden_rows(0).contains(&8));
    assert!(!sizes.is_manual_row(8));

    // ht="0" で隠れていた行を見せると、ht と customHeight が外れる。
    let mut sizes = again.book.sizes(0).clone();
    sizes.set_hidden(Axis::Rows, 8, 8, false);
    again.book.set_sizes(0, "表示", sizes).unwrap();
    let shown = write(&again);
    let sheet = part(&shown, SHEET);
    assert!(!sheet.contains("<row r=\"8\""), "{sheet}");
    assert!(!load(shown).book.hidden_rows(0).contains(&8));
}

#[test]
fn wrapped_multiline_text_survives() {
    let cases = [
        ("A1", "1行目\n2行目", true),
        ("A2", "前後   連続  空白", true),
        ("A3", "\n先頭と末尾の改行\n", true),
        ("A4", "\n  1行目   間  \n\n末尾\n", false),
    ];
    let mut opened = fresh();
    for (place, text, wrap) in cases {
        let cell = at(place);
        opened.book.type_text(0, cell, text).unwrap();
        // 改行を入れると折り返しになる。A4 は、そのあと折り返しを外した場合。
        let patch = StylePatch { wrap: Some(wrap), ..Default::default() };
        opened.book.apply_style(0, Area::cell(cell), &patch).unwrap();
    }
    let bytes = round_trip(&opened);
    assert!(part(&bytes, "xl/styles.xml").contains("wrapText=\"1\""));
    let again = load(bytes);
    for (place, text, wrap) in cases {
        let cell = at(place);
        assert_eq!(again.book.value(0, cell), Value::Text(text.into()), "{place}");
        assert_eq!(again.book.style(0).get(cell).wrap, wrap, "{place}");
    }
}

#[test]
fn styles_and_sizes_survive() {
    for mut opened in [fresh(), load(sample())] {
        let book = &mut opened.book;
        for (index, patch) in patches().iter().enumerate() {
            let row = index as u32 + 2;
            let last = Pos::new(row + 2, index as u32 + 3);
            book.apply_style(0, Area { first: Pos::new(row, 2), last }, patch).unwrap();
        }
        book.apply_style(0, area("A5:XFD5"), &patches()[1]).unwrap();
        book.apply_style(0, area("E1:E1048576"), &patches()[0]).unwrap();
        let mut sizes = book.sizes(0).clone();
        sizes.set_col_width(2, 133.);
        sizes.set_col_width(6, 41.);
        sizes.set_row_height(3, 57.);
        sizes.set_hidden(Axis::Columns, 7, 9, true);
        sizes.set_hidden(Axis::Rows, 12, 14, true);
        book.set_sizes(0, "大きさ", sizes).unwrap();
        book.merge_cells_clearing(0, area("H2:I3")).unwrap();
        book.set_frozen(0, Frozen::new(2, 3)).unwrap();
        let sheet = part(&round_trip(&opened), SHEET);
        assert!(sheet.contains("activePane=\"bottomRight\""), "{sheet}");
    }
}

#[test]
fn conditions_survive() {
    for mut opened in [fresh(), load(sample())] {
        for (index, kind) in conditions().into_iter().enumerate() {
            let rule = condition::Rule {
                areas: vec![area("C3:D9"), area("F2:F5")],
                priority: index as u32 + 2,
                stop_if_true: index % 2 == 0,
                kind,
            };
            opened.book.add_condition(0, rule).unwrap();
        }
        let bytes = round_trip(&opened);
        assert_eq!(part(&bytes, SHEET).matches("<x14:cfRule").count(), 3);
        // 消したものは、拡張の置き場所からも消える。
        let mut again = load(bytes);
        while !again.book.conditions(0).is_empty() {
            again.book.remove_condition(0, 0).unwrap();
        }
        let sheet = part(&round_trip(&again), SHEET);
        assert!(!sheet.contains("cfRule") && !sheet.contains("x14:id"), "{sheet}");
    }
}

#[test]
fn validations_survive() {
    for mut opened in [fresh(), load(sample())] {
        for (index, rule) in validations().into_iter().enumerate() {
            let place = Pos::new(3, index as u32 + 2);
            let last = Pos::new(8, place.column);
            opened.book.set_validation(0, Area { first: place, last }, rule).unwrap();
        }
        opened.book.clear_validation(0, area("C4:D5")).unwrap();
        round_trip(&opened);
        opened.book.clear_validation(0, area("A1:XFD1048576")).unwrap();
        assert!(!part(&round_trip(&opened), SHEET).contains("dataValidation"));
    }
}

#[test]
fn filters_survive() {
    let number = |op, value| filter::Rule::Number(op, value);
    let text = |op, text: &str| filter::Rule::Text(op, text.into());
    let all = [
        filter::Condition::Values(["".into(), "3".into()].into()),
        filter::Condition::Blank,
        filter::Condition::NotBlank,
        filter::Condition::Custom { first: number(NumberOp::GreaterOrEqual, 3.), second: None },
        filter::Condition::Custom {
            first: text(TextOp::Contains, "a*b"),
            second: Some((Join::Or, text(TextOp::NotContains, "~"))),
        },
        filter::Condition::Custom {
            first: text(TextOp::StartsWith, "x"),
            second: Some((Join::And, text(TextOp::EndsWith, "?"))),
        },
        filter::Condition::TopBottom { top: false, count: 2, percent: false },
        filter::Condition::TopBottom { top: true, count: 50, percent: true },
    ];
    for condition in all {
        let mut opened = fresh();
        for row in 1..=9u32 {
            opened.book.type_text(0, Pos::new(row, 2), &(row * 7 % 5).to_string()).unwrap();
        }
        let mut wanted = Filter::new(area("B1:C9")).unwrap();
        wanted.set_condition(2, condition);
        opened.book.set_filter(0, Some(wanted)).unwrap();
        round_trip(&opened);
    }
}

/// アプリが知らない決まりは、ほかを変えても残す。
#[test]
fn unknown_rules_are_kept() {
    let icons = "<conditionalFormatting sqref=\"B2:B6\"><cfRule type=\"iconSet\" priority=\"9\">\
        <iconSet><cfvo type=\"percent\" val=\"0\"/><cfvo type=\"percent\" val=\"33\"/>\
        <cfvo type=\"percent\" val=\"67\"/></iconSet></cfRule></conditionalFormatting>";
    let list = "<dataValidation type=\"list\" sqref=\"F2:F9\"><formula1>INDIRECT(A2)</formula1>\
        </dataValidation>";
    let text = part(&sample(), SHEET);
    let text = text.replace(
        "<dataValidations count=\"1\">",
        &format!("{icons}<dataValidations count=\"2\">{list}"),
    );
    let mut parts = common::PARTS.to_vec();
    parts.iter_mut().find(|(name, _)| *name == SHEET).unwrap().1 = &text;
    let mut opened = load(common::pack(&parts));
    assert_eq!(opened.notes.iter().filter(|note| note.contains("見せられない")).count(), 2);
    let rule = validations().remove(0);
    opened.book.set_validation(0, area("F4:F5"), rule).unwrap();
    opened.book.remove_condition(0, 0).unwrap();
    let sheet = part(&write(&opened), SHEET);
    assert!(sheet.contains(icons), "{sheet}");
    assert!(sheet.contains("sqref=\"F2:F3 F6:F9\"><formula1>INDIRECT(A2)"), "{sheet}");
    assert!(!sheet.contains("$D2&gt;500"), "{sheet}");
}

/// テーブルの中の結合と、一部だけに重なるフィルターは断る。テーブル自身の絞り込みは、テーブルに書く。
#[test]
fn what_a_table_forbids_is_refused() {
    let mut opened = load(sample());
    assert!(opened.book.merge_cells_clearing(0, area("A3:B3")).is_err());
    assert!(opened.book.set_filter(0, Filter::new(area("A1:C4"))).is_err());
    opened.book.set_filter(0, Filter::new(area("A1:D6"))).unwrap();
    assert!(opened.template.unwritable(&opened.book).is_empty());
    let sheet = part(&write(&opened), SHEET);
    assert!(!sheet.contains("A3:B3") && !sheet.contains("<autoFilter"), "{sheet}");
}

#[test]
fn dates_in_filters_are_read() {
    let filter = "</sheetData><autoFilter ref=\"F1:G6\"><filterColumn colId=\"0\"><filters>\
        <dateGroupItem year=\"2023\" month=\"3\" dateTimeGrouping=\"month\"/></filters>\
        </filterColumn></autoFilter>";
    let opened = load(sample_with(SHEET, "</sheetData>", filter));
    let hidden = opened.book.hidden_rows(0);
    assert!(!hidden.contains(&2) && hidden.contains(&3), "{hidden:?}");
}

#[test]
fn random_settings_survive_a_round_trip() {
    let threads: Vec<_> = (0..4u64)
        .map(|thread| {
            std::thread::spawn(move || {
                for seed in 0..40 {
                    random_settings(thread * 100 + seed);
                }
            })
        })
        .collect();
    threads.into_iter().for_each(|thread| thread.join().unwrap());
}

fn random_settings(seed: u64) {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 33) as usize % limit
    };
    let mut opened = if seed.is_multiple_of(2) { load(sample()) } else { fresh() };
    let (patches, conditions, validations) = (patches(), conditions(), validations());
    let mut log = Vec::new();
    for step in 0..12 {
        let book = &mut opened.book;
        let sheet = next(book.sheet_names().count());
        let axis = if next(2) == 0 { Axis::Rows } else { Axis::Columns };
        let line = 1 + next(9) as u32;
        let first = Pos::new(1 + next(9) as u32, 1 + next(9) as u32);
        let last = Pos::new(first.row + next(4) as u32, first.column + next(3) as u32);
        let place = match next(6) {
            0 => Area { first: Pos::new(first.row, 1), last: Pos::new(last.row, 16_384) },
            1 => Area { first: Pos::new(1, first.column), last: Pos::new(1_048_576, last.column) },
            _ => Area { first, last },
        };
        let small = Area { first, last };
        let kind = next(14);
        log.push(format!("{kind} {sheet} {axis:?} {line} {place}"));
        let done = match kind {
            0 => book.insert(sheet, axis, line, 1 + next(2) as u32).is_ok(),
            1 => book.delete(sheet, axis, line, 1 + next(2) as u32).is_ok(),
            2 | 3 => book.apply_style(sheet, place, &patches[next(patches.len())]).is_ok(),
            4 | 5 => {
                let kind = conditions[next(conditions.len())].clone();
                let priority = step + 2;
                let rule =
                    condition::Rule { areas: vec![place], priority, stop_if_true: false, kind };
                book.add_condition(sheet, rule).is_ok()
            }
            6 | 7 => {
                let rule = validations[next(validations.len())].clone();
                book.set_validation(sheet, place, rule).is_ok()
            }
            8 => {
                let mut sizes = book.sizes(sheet).clone();
                sizes.set_col_width(line, 30. + next(200) as f32);
                sizes.set_row_height(first.row, 12. + next(80) as f32);
                sizes.set_hidden(axis, line, line + 1, next(2) == 0);
                book.set_sizes(sheet, "大きさ", sizes).is_ok()
            }
            9 => book.set_frozen(sheet, Frozen::new(next(4) as u32, next(3) as u32)).is_ok(),
            10 => {
                // テーブルの中の結合は書けないので、離れたところで確かめる。
                let far = |at: Pos| Pos::new(at.row + 12, at.column);
                let moved = Area { first: far(small.first), last: far(small.last) };
                book.merge_cells_clearing(sheet, moved).is_ok()
            }
            11 => book.undo().is_ok(),
            12 => book.add_sheet().is_ok(),
            _ => book.move_sheet(sheet, 0).is_ok(),
        };
        let _ = done;
    }
    let again = load(write(&opened));
    // 名前の行と、文字にした見出しの分は、ほかのテストで確かめている。
    assert_same(&again.book, &opened.book, &format!("{seed}: {log:#?}"));
}
