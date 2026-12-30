//! 範囲と値に付けた名前の、一覧・追加・変更・削除。

use std::sync::Arc;

use crate::address::Pos;
use crate::book::{Book, EditError, Result, same_name};
use crate::condition;
use crate::entry::reference;
use crate::extras::{BookSnapshot, ExtrasEdit};
use crate::history::{Change, Edit};
use crate::layout::Area;
use crate::load::{Name, Target};
use crate::refs::{bracket_end, is_word, rewrite, word_end};
use crate::validation;
use crate::value::{Content, Kept, Value};

/// 画面に見せる名前。
#[derive(Clone, Debug, PartialEq)]
pub struct NameInfo {
    pub name: String,
    /// 今のシートの番号。`None` ならブック全体で使える。
    pub scope: Option<usize>,
    /// 指しているもの。先頭の `=` は含まない。
    pub refers: String,
    /// 指している範囲。
    pub area: Option<(usize, Area)>,
    /// 変えられるか。対応していない内容の名前は、見せるだけにする。
    pub editable: bool,
    /// ファイルにあった名前なら、初めの名前と、使えるシートの初めの番号。
    pub origin: Option<(String, Option<usize>)>,
    pub edited: bool,
}

/// 文字の中で、名前を使っている所ごとに `change` を呼ぶ。文字列・シートの名前・関数は除く。
/// `change` には、「Sheet1!売上」のように付いたシートの名前も渡す。
fn each_word(text: &str, mut change: impl FnMut(Option<&str>, &str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut sheet: Option<String> = None;
    let mut quoted = false;
    while at < text.len() {
        let rest = &text[at..];
        let was_quoted = std::mem::take(&mut quoted);
        let before = if rest.starts_with('!') { None } else { sheet.take() };
        let end = match rest.as_bytes()[0] {
            b'"' => rest[1..].find('"').map_or(rest.len(), |end| end + 2),
            b'\'' => {
                let end = rest[1..].find('\'').map_or(rest.len(), |end| end + 2);
                let inner = rest[1..end].trim_end_matches('\'');
                // 「''」は、名前の中の「'」。
                sheet = Some(match before.filter(|_| was_quoted) {
                    Some(name) => format!("{name}'{inner}"),
                    None => inner.to_owned(),
                });
                quoted = true;
                end
            }
            b'[' => bracket_end(rest),
            b'#' => 1 + rest[1..].find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(0),
            _ if is_word(rest.chars().next().unwrap_or(' ')) => {
                let end = word_end(rest);
                let next = rest[end..].trim_start_matches([' ', '\n']).chars().next();
                if rest[end..].starts_with('!') {
                    sheet = Some(rest[..end].to_owned());
                }
                if !matches!(next, Some('(' | '!' | '['))
                    && let Some(new) = change(before.as_deref(), &rest[..end])
                {
                    out.push_str(&new);
                    at += end;
                    continue;
                }
                end
            }
            _ => rest.chars().next().map_or(1, char::len_utf8),
        };
        out.push_str(&rest[..end]);
        at += end;
    }
    out
}

/// 数式の中の名前を付け替える。
fn rename_in(text: &str, old: &str, new: &str, is_it: impl Fn(Option<&str>) -> bool) -> String {
    each_word(text, |sheet, word| (same_name(word, old) && is_it(sheet)).then(|| new.to_owned()))
}

fn mentions(text: &str, name: &str, is_it: impl Fn(Option<&str>) -> bool) -> bool {
    let mut found = false;
    each_word(text, |sheet, word| {
        found |= same_name(word, name) && is_it(sheet);
        None
    });
    found
}

/// 名前として使えるか。使えなければ、その理由。
pub fn check_name(name: &str) -> std::result::Result<(), &'static str> {
    let first = name.chars().next().ok_or("名前を入れてください")?;
    if name.encode_utf16().count() > 255 {
        return Err("名前は255文字までです");
    }
    if !(first.is_alphabetic() || first == '_' || first == '\\') {
        return Err("名前は文字で始めてください。数字や記号では始められません");
    }
    let allowed =
        |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '\\' | '?' | 'ー' | '々');
    if !name.chars().all(allowed) {
        return Err("名前に空白や記号は使えません（_ と . は使えます）");
    }
    let upper = name.to_uppercase();
    // 「R1C1」の形の番地と紛れるもの。
    let digits = |text: &str| text.chars().all(|c| c.is_ascii_digit());
    let r1c1 = upper.strip_prefix('R').is_some_and(|rest| {
        rest.split_once('C').map_or(digits(rest), |(row, column)| digits(row) && digits(column))
    }) || upper.strip_prefix('C').is_some_and(digits);
    if Pos::parse(&upper).is_some() || r1c1 || matches!(upper.as_str(), "TRUE" | "FALSE") {
        return Err("セルの番地などと紛れる名前は使えません");
    }
    Ok(())
}

impl Book {
    /// 1つのシートの範囲か、値を読む。`home` は、シートの指定がないときのシート。
    fn read_target(&self, text: &str, home: usize) -> Result<Target> {
        let text = text.trim();
        let text = text.strip_prefix('=').unwrap_or(text).trim();
        if let Ok(number) = text.parse::<f64>()
            && number.is_finite()
        {
            return Ok(Target::Value(Value::Number(number)));
        }
        if let Some(inner) = text.strip_prefix('"').and_then(|text| text.strip_suffix('"'))
            && !inner.replace("\"\"", "").contains('"')
        {
            return Ok(Target::Value(Value::Text(inner.replace("\"\"", "\""))));
        }
        match text.to_uppercase().as_str() {
            "TRUE" => return Ok(Target::Value(Value::Bool(true))),
            "FALSE" => return Ok(Target::Value(Value::Bool(false))),
            _ => {}
        }
        let mut found = None;
        let mut unknown = false;
        let rest = rewrite(text, |reference| {
            let sheet = match &reference.sheet {
                Some(name) => self.sheet_index(name),
                None => Some(home),
            };
            unknown |= sheet.is_none();
            if let (Some(sheet), Some(shape), false, None, None) =
                (sheet, reference.shape, reference.external, reference.last_sheet, &found)
            {
                found = Some((sheet, Area::from(shape)));
                return Some(String::new());
            }
            None
        });
        match found {
            Some((sheet, area)) if rest.is_empty() => Ok(Target::Area(sheet, area)),
            _ if unknown => Err(EditError::NoSuchSheet),
            _ => {
                Err(EditError::Name("1つの範囲（例：B2:B10）か、数字か、\"文字\" を入れてください"))
            }
        }
    }

    pub fn name_list(&self) -> Vec<NameInfo> {
        let mut since = None;
        let mut show = |name: &Name| {
            if since.as_ref().is_none_or(|(at, _)| *at != name.since) {
                since = Some((name.since, self.layout_since(name.since)));
            }
            let layout = &since.as_ref()?.1;
            let scope = match name.scope {
                Some(first) => Some(layout.now(first)?),
                None => None,
            };
            let mut area = None;
            let refers = match &name.target {
                Target::Area(first, old) => {
                    area = layout.now(*first).zip(layout.area(*first, *old));
                    match area {
                        Some((sheet, area)) => {
                            let shown = self.sheet_names().nth(sheet).unwrap_or_default();
                            fixed(&reference(area, Some(shown)))
                        }
                        None => "#REF!".to_owned(),
                    }
                }
                Target::Value(Value::Text(text)) => format!("\"{}\"", text.replace('"', "\"\"")),
                Target::Value(Value::Number(number)) => crate::format::plain(*number),
                Target::Value(value) => value.to_string(),
                Target::Unsupported => layout.formula(&name.raw, name.scope),
            };
            let editable = !matches!(name.target, Target::Unsupported);
            Some(NameInfo {
                name: name.name.clone(),
                scope,
                refers,
                area,
                editable,
                origin: name.origin.clone(),
                edited: name.edited,
            })
        };
        // 消えたシートだけで使えた名前は、見せない。
        self.names.iter().filter_map(&mut show).collect()
    }

    fn name_index(&self, name: &str, scope: Option<usize>) -> Option<usize> {
        self.names.iter().position(|known| {
            let home = known.scope.map(|first| self.layout_since(known.since).now(first));
            same_name(&known.name, name) && home == scope.map(Some)
        })
    }

    /// 数式の中の `name` が、その名前を指すか。`home` は数式のシート、`sheet` は付いたシートの名前。
    /// 同じ名前がシート用と全体用にあれば、シート用のほうを指す。
    fn name_test(
        &self,
        name: &str,
        scope: Option<usize>,
    ) -> impl Fn(usize, Option<&str>) -> bool + use<'_> {
        let own: Vec<usize> =
            (0..self.sheets.len()).filter(|s| self.name_index(name, Some(*s)).is_some()).collect();
        move |home, sheet| {
            let Some(place) = sheet.map_or(Some(home), |sheet| self.sheet_index(sheet)) else {
                return false;
            };
            scope.map_or_else(|| !own.contains(&place), |scope| scope == place)
        }
    }

    /// その名前を使っているセル。計算できずに残している数式も含む。
    fn name_users(
        &self,
        name: &str,
        is_it: impl Fn(usize, Option<&str>) -> bool,
    ) -> Vec<(usize, Pos)> {
        let count = self.sheets.len();
        let mut found = Vec::new();
        for sheet in 0..count {
            let uses = |text: &str| mentions(text, name, |place| is_it(sheet, place));
            let formulas = self.formulas(sheet).filter(|(_, text)| uses(text));
            found.extend(formulas.map(|(at, _)| (sheet, at)));
            let kept = self.kept(sheet).filter(|(_, kept)| uses(&kept.text));
            found.extend(kept.map(|(at, _)| (sheet, at)));
        }
        found
    }

    /// その名前を使っている数式の数。
    pub fn count_name_users(&self, name: &str, scope: Option<usize>) -> usize {
        self.name_users(name, self.name_test(name, scope)).len()
    }

    fn check_new_name(
        &self,
        name: &str,
        scope: Option<usize>,
        except: Option<usize>,
    ) -> Result<()> {
        check_name(name).map_err(EditError::Name)?;
        if self.name_index(name, scope).is_some_and(|index| Some(index) != except) {
            return Err(EditError::Name("同じ名前がすでにあります"));
        }
        // 元のファイルの名前を直すだけのときは、もとの重なりを咎めない。
        let same = except.is_some_and(|index| same_name(&self.names[index].name, name));
        if !same && self.all_tables().any(|(_, table)| same_name(&table.name, name)) {
            return Err(EditError::Name("同じ名前のテーブルがあります"));
        }
        Ok(())
    }

    /// 名前を付ける。`home` は、`refers` にシートの指定がないときのシート。
    pub fn add_name(
        &mut self,
        name: &str,
        scope: Option<usize>,
        refers: &str,
        home: usize,
    ) -> Result<()> {
        self.check_new_name(name, scope, None)?;
        let new = Name {
            name: name.to_owned(),
            scope,
            target: self.read_target(refers, home)?,
            since: self.journal_len(),
            ..Name::default()
        };
        let mut names = (*self.names).clone();
        names.push(new);
        self.perform_names("名前の追加", names, Vec::new())
    }

    /// 名前か、指すものを変える。名前を変えたら、使っている所も変える。
    pub fn change_name(
        &mut self,
        old: &str,
        scope: Option<usize>,
        new: &str,
        refers: &str,
        home: usize,
    ) -> Result<()> {
        let index = self.name_index(old, scope).ok_or(EditError::Name("その名前はありません"))?;
        self.check_new_name(new, scope, Some(index))?;
        if matches!(self.names[index].target, Target::Unsupported) {
            return Err(EditError::Name("この名前の内容には対応していません"));
        }
        let target = self.read_target(refers, home)?;
        let mut names = (*self.names).clone();
        let changed = &mut names[index];
        changed.name = new.to_owned();
        changed.target = target;
        changed.scope = scope;
        changed.since = self.journal_len();
        changed.edited = true;
        let mut more = Vec::new();
        if old != new {
            more = self.rename_users(old, scope, new);
        }
        self.perform_names("名前の変更", names, more)
    }

    pub fn delete_name(&mut self, name: &str, scope: Option<usize>) -> Result<()> {
        let index = self.name_index(name, scope).ok_or(EditError::Name("その名前はありません"))?;
        let mut names = (*self.names).clone();
        names.remove(index);
        self.perform_names("名前の削除", names, Vec::new())
    }

    /// 数式・条件付き書式・入力規則の中の名前を付け替える変更。
    fn rename_users(&self, old: &str, scope: Option<usize>, new: &str) -> Vec<Edit> {
        let mut edits = Vec::new();
        let is_it = self.name_test(old, scope);
        let all = self.name_users(old, &is_it);
        let rename =
            |text: &str, sheet: usize| rename_in(text, old, new, |place| is_it(sheet, place));
        for sheet in 0..self.sheets.len() {
            let users = all.iter().filter(|(at, _)| *at == sheet);
            let changes: Vec<Change> = users
                .map(|&(_, at)| {
                    let before = self.cell(sheet, at);
                    let mut after = before.clone();
                    let text = rename(&self.formula(sheet, at).unwrap_or_default(), sheet);
                    after.content = match &before.content {
                        Content::Kept(kept) => Content::Kept(Arc::new(Kept {
                            text,
                            since: self.journal_len(),
                            home: sheet,
                            ..(**kept).clone()
                        })),
                        _ => Content::Formula(text),
                    };
                    Change { at, before, after }
                })
                .collect();
            if !changes.is_empty() {
                edits.push(Edit::Cells { sheet, changes });
            }
        }
        let before = self.extras.snapshot();
        let mut sheets = (*before.sheets).clone();
        for (sheet, extras) in sheets.iter_mut().enumerate() {
            let mut rules = (*extras.conditions).clone();
            for rule in &mut rules {
                if let condition::RuleKind::Format {
                    condition: condition::Condition::Formula(text),
                    ..
                } = &mut rule.kind
                {
                    *text = rename(text, sheet);
                }
            }
            if rules != *extras.conditions {
                extras.conditions = Arc::new(rules);
            }
            let mut updated = validation::Rules::new();
            for entry in extras.validations.entries() {
                let mut entry = entry.clone();
                if let validation::Kind::Formula(text) = &mut entry.rule.kind {
                    *text = rename(text, sheet);
                }
                updated.load(entry);
            }
            if updated != *extras.validations {
                extras.validations = Arc::new(updated);
            }
        }
        if sheets != *before.sheets {
            let after = BookSnapshot { sheets: Arc::new(sheets), charts: before.charts.clone() };
            edits.push(Edit::Extras(ExtrasEdit::Book { before, after }));
        }
        edits
    }

    /// 指す範囲を `change` で変える。どれも変わらなければ `None`。
    pub(crate) fn moved_names(&self, change: impl Fn(usize, Area) -> Option<Area>) -> Option<Edit> {
        let mut names = (*self.names).clone();
        for name in &mut names {
            let Target::Area(first, old) = &name.target else { continue };
            let layout = self.layout_since(name.since);
            let scope = name.scope.map(|first| layout.now(first));
            if let Some((sheet, area)) = layout.now(*first).zip(layout.area(*first, *old))
                && let Some(next) = change(sheet, area)
                && scope != Some(None)
            {
                name.scope = scope.flatten();
                name.target = Target::Area(sheet, next);
                name.since = self.journal_len();
                name.edited = true;
            }
        }
        let changed = names != *self.names;
        changed.then(|| Edit::Names { before: self.names.clone(), after: Arc::new(names) })
    }

    fn perform_names(
        &mut self,
        label: &'static str,
        names: Vec<Name>,
        more: Vec<Edit>,
    ) -> Result<()> {
        let mut edits = vec![Edit::Names { before: self.names.clone(), after: Arc::new(names) }];
        edits.extend(more);
        self.perform_many(label, edits)
    }

    /// 名前の一覧を取り替え、使っている数式を計算し直せるようにする。
    pub(crate) fn put_names(&mut self, names: &Arc<Vec<Name>>) -> Result<()> {
        let old = std::mem::replace(&mut self.names, names.clone());
        let gone = old.iter().filter(|name| !names.contains(name));
        let new: Vec<Name> = names.iter().filter(|name| !old.contains(name)).cloned().collect();
        let gone: Vec<Name> = gone.cloned().collect();
        for name in &gone {
            self.undefine(name);
        }
        for name in &new {
            self.define(name)?;
        }
        self.rewrite_name_users(gone.iter().chain(&new))
    }

    /// エンジンは、後から付いた名前と、前からある数式を結び付けない。書き直して結び付ける。
    pub(crate) fn rewrite_name_users<'a>(
        &mut self,
        names: impl Iterator<Item = &'a Name>,
    ) -> Result<()> {
        let mut users: Vec<(usize, Pos)> = Vec::new();
        for name in names {
            users.extend(self.name_users(&name.name, |_, _| true));
        }
        users.sort_unstable();
        users.dedup();
        for (sheet, at) in users {
            let cell = self.cell(sheet, at);
            if matches!(cell.content, Content::Formula(_)) {
                self.write(sheet, [(at, &cell)].into_iter())?;
            }
        }
        Ok(())
    }
}

/// すべての番地に「$」を付ける。
fn fixed(text: &str) -> String {
    rewrite(text, |found| {
        let shape = found.shape?.map(
            |row| Some(crate::refs::Line { fixed: true, ..row }),
            |column| Some(crate::refs::Line { fixed: true, ..column }),
        )?;
        Some(format!("{}{shape}", found.prefix))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_are_renamed() {
        let text = "=SUM(売上)+売上!A1+\"売上\"+売上(1)+'売上'!B1+x.売上+Sheet1!売上";
        assert_eq!(
            rename_in(text, "売上", "金額", |_| true),
            "=SUM(金額)+売上!A1+\"売上\"+売上(1)+'売上'!B1+x.売上+Sheet1!金額"
        );
    }

    #[test]
    fn sheets_before_names_are_told_apart() {
        let text = "=売上+Sheet1!売上+'a''b'!売上+'c d'!A1+売上";
        let mut seen = Vec::new();
        each_word(text, |sheet, word| {
            if word == "売上" {
                seen.push(sheet.map(str::to_owned));
            }
            None
        });
        let named = |name: &str| Some(name.to_owned());
        assert_eq!(seen, [None, named("Sheet1"), named("a'b"), None]);
    }

    #[test]
    fn only_formulas_that_mean_the_name_change() {
        let mut book = book();
        book.add_sheet().unwrap();
        book.add_name("率", None, "=Sheet1!A1", 0).unwrap();
        book.add_name("率", Some(1), "=Sheet1!A2", 0).unwrap();
        book.type_text(0, at("C1"), "=率+Sheet2!率").unwrap();
        book.type_text(1, at("C1"), "=率").unwrap();
        assert_eq!(book.count_name_users("率", None), 1);
        assert_eq!(book.count_name_users("率", Some(1)), 2);
        book.change_name("率", Some(1), "割合", "=Sheet1!A2", 0).unwrap();
        assert_eq!(book.formula(0, at("C1")).unwrap(), "=率+Sheet2!割合");
        assert_eq!(book.formula(1, at("C1")).unwrap(), "=割合");
        assert_eq!(book.value(1, at("C1")), Value::Number(20.));
    }

    #[test]
    fn names_come_back_with_their_sheet() {
        let mut book = book();
        book.add_sheet().unwrap();
        book.type_text(1, at("A1"), "7").unwrap();
        book.add_name("外", None, "=Sheet2!A1", 0).unwrap();
        book.add_name("内", Some(1), "=Sheet2!A1", 0).unwrap();
        book.type_text(0, at("C1"), "=外+1").unwrap();
        book.type_text(1, at("C1"), "=内+外").unwrap();
        book.delete_sheet(1).unwrap();
        assert!(matches!(book.value(0, at("C1")), Value::Error(_)));
        book.undo().unwrap();
        assert_eq!(book.value(0, at("C1")), Value::Number(8.));
        assert_eq!(book.value(1, at("C1")), Value::Number(14.));
        book.type_text(1, at("A1"), "8").unwrap();
        assert_eq!(book.value(0, at("C1")), Value::Number(9.));
        assert_eq!(book.value(1, at("C1")), Value::Number(16.));
    }

    #[test]
    fn confusing_names_are_refused() {
        for good in ["売上", "Tax_Rate", "_a", "ABCD1", "消費税.率", "データ", "RATE"] {
            assert_eq!(check_name(good), Ok(()), "{good}");
        }
        for bad in
            ["", "1月", "A1", "xfd12", "R", "c", "R1C1", "r5", "a b", "a-b", "TRUE", "売上！"]
        {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    fn book() -> Book {
        let mut book = Book::new();
        for (row, number) in [(1, "10"), (2, "20"), (3, "30")] {
            book.type_text(0, Pos::new(row, 1), number).unwrap();
        }
        book
    }

    fn at(text: &str) -> Pos {
        Pos::parse(text).unwrap()
    }

    #[test]
    fn names_work_in_formulas_and_undo() {
        let mut book = book();
        // 付ける前に使っていた名前も、付ければ計算できる。
        book.type_text(0, at("C1"), "=SUM(売上)").unwrap();
        book.add_name("売上", None, "=A1:A3", 0).unwrap();
        assert_eq!(book.value(0, at("C1")), Value::Number(60.));
        assert_eq!(book.name_list()[0].refers, "Sheet1!$A$1:$A$3");
        assert_eq!(book.count_name_users("売上", None), 1);

        book.change_name("売上", None, "金額", "Sheet1!A1:A2", 0).unwrap();
        assert_eq!(book.formula(0, at("C1")).unwrap(), "=SUM(金額)");
        assert_eq!(book.value(0, at("C1")), Value::Number(30.));
        book.undo().unwrap();
        assert_eq!(book.formula(0, at("C1")).unwrap(), "=SUM(売上)");
        assert_eq!(book.value(0, at("C1")), Value::Number(60.));
        book.redo().unwrap();
        assert_eq!(book.value(0, at("C1")), Value::Number(30.));

        book.delete_name("金額", None).unwrap();
        assert!(matches!(book.value(0, at("C1")), Value::Error(_)));
        book.undo().unwrap();
        assert_eq!(book.value(0, at("C1")), Value::Number(30.));
    }

    #[test]
    fn names_follow_rows_and_sheets() {
        let mut book = book();
        book.insert(0, crate::Axis::Rows, 1, 2).unwrap();
        book.add_name("率", None, "=A3", 0).unwrap();
        book.add_name("定数", None, "0.1", 0).unwrap();
        book.type_text(0, at("C1"), "=率*定数").unwrap();
        book.insert(0, crate::Axis::Rows, 1, 1).unwrap();
        assert_eq!(book.name_list()[0].refers, "Sheet1!$A$4");
        assert_eq!(book.value(0, at("C2")), Value::Number(1.));
        book.rename_sheet(0, "表 1").unwrap();
        assert_eq!(book.name_list()[0].refers, "'表 1'!$A$4");
        for _ in 0..2 {
            book.undo().unwrap();
        }
        assert_eq!(book.name_list()[0].refers, "Sheet1!$A$3");
        assert_eq!(book.value(0, at("C1")), Value::Number(1.));
        assert!(book.add_name("率", None, "1", 0).is_err());
        assert!(book.add_name("誤り", None, "=A1+1", 0).is_err());
        assert!(book.add_name("誤り", None, "=ない!A1", 0).is_err());
    }
}
