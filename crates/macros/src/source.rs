//! VBA のコードを、続きの行・注釈・`:` の区切りを片付けて、文に分ける。

use std::ops::RangeInclusive;

/// 1つの文。流れに関わるものは、種類で分ける。式は、元の文字のまま持つ。
#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    If(String),
    ElseIf(String),
    Else,
    EndIf,
    Select(String),
    Case(String),
    EndSelect,
    /// `For` と `For Each`。
    For(String),
    ForEach(String),
    /// 閉じる繰り返しの数。
    Next(usize),
    /// 条件と、`Until` か。
    Do(Option<(String, bool)>),
    Loop(Option<(String, bool)>),
    With(String),
    EndWith,
    Label(String),
    Comment(String),
    Plain(String),
    /// 手続きの始まり。種類と名前。
    Start(&'static str, String),
    /// 手続きの終わり。
    Finish,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub token: Token,
    /// 元の行。0 から数える。
    pub lines: RangeInclusive<usize>,
}

pub fn statements(lines: &[String]) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let first = at;
        let mut text = String::new();
        loop {
            let line = lines[at].trim_end();
            let more = line.strip_suffix('_').filter(|l| l.is_empty() || l.ends_with([' ', '\t']));
            text.push_str(more.unwrap_or(line));
            at += 1;
            if more.is_none() || at == lines.len() {
                break;
            }
        }
        let mut push = |token| out.push(Statement { token, lines: first..=at - 1 });
        let (code, comment) = split_comment(&text);
        if let Some(comment) = comment.map(str::trim).filter(|c| !c.is_empty()) {
            push(Token::Comment(comment.to_owned()));
        }
        read_line(code, &mut push);
    }
    out
}

/// 注釈を切り離す。
fn split_comment(text: &str) -> (&str, Option<&str>) {
    for (at, c) in outside_strings(text) {
        if c == '\'' {
            return (&text[..at], Some(&text[at + 1..]));
        }
        // `Rem` は、文の始まりにあるときだけ。
        if matches!(c, 'R' | 'r')
            && let Some(rest) = keyword(&text[at..], "Rem")
        {
            let starts = text[..at].trim_end();
            if starts.is_empty() || starts.ends_with(':') {
                return (&text[..at], Some(rest));
            }
        }
    }
    (text, None)
}

/// 文字列と日付の外にある文字。
pub fn outside_strings(text: &str) -> impl Iterator<Item = (usize, char)> {
    let mut skip = 0;
    text.char_indices().filter(move |&(at, c)| {
        if at < skip {
            return false;
        }
        match c {
            '"' => skip = string_end(text, at),
            '#' => skip = date_end(text, at).unwrap_or(0),
            _ => {}
        }
        true
    })
}

/// `at` の `"` で始まる文字列の終わり（閉じる `"` の次）。
pub fn string_end(text: &str, at: usize) -> usize {
    let mut from = at + 1;
    while let Some(found) = text[from..].find('"') {
        from += found + 1;
        if !text[from..].starts_with('"') {
            return from;
        }
        from += 1;
    }
    text.len()
}

/// `at` の `#` で始まる日付の終わり。日付でなければ `None`（`#1` のようなファイル番号など）。
pub fn date_end(text: &str, at: usize) -> Option<usize> {
    let body = &text[at + 1..];
    let body = &body[..body.find('#')?];
    let parts = body.split(|c: char| !c.is_ascii_alphabetic()).filter(|word| !word.is_empty());
    let months = "janfebmaraprmayjunjulaugsepoctnovdec";
    let known = |word: &str| {
        let word = word.to_ascii_lowercase();
        matches!(word.as_str(), "am" | "pm") || word.get(..3).is_some_and(|m| months.contains(m))
    };
    let shaped = body.starts_with(|c: char| c.is_ascii_alphanumeric())
        && body.contains(|c: char| c.is_ascii_digit())
        && body.contains(['/', '-', ':', ' '])
        && body.chars().all(|c| c.is_ascii_alphanumeric() || " /-:,".contains(c));
    (shaped && parts.into_iter().all(known)).then_some(at + 1 + body.len() + 1)
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 頭が決まりの語なら、その後ろを返す。大文字と小文字は区別しない。
pub fn keyword<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let head = text.get(..word.len())?;
    let rest = &text[word.len()..];
    (head.eq_ignore_ascii_case(word) && !rest.starts_with(is_word)).then_some(rest)
}

/// 続いた決まりの語の後ろを返す。
pub fn keywords<'a>(text: &'a str, words: &str) -> Option<&'a str> {
    let mut rest = text;
    for word in words.split(' ') {
        rest = keyword(rest.trim_start(), word)?;
    }
    Some(rest.trim())
}

/// 文字列の外にある決まりの語を探し、その前と後ろに分ける。
pub fn split_at_word<'a>(text: &'a str, word: &str) -> Option<(&'a str, &'a str)> {
    outside_strings(text).find_map(|(at, _)| {
        let starts = !text[..at].ends_with(|c| is_word(c) || c == '.');
        let rest = starts.then(|| keyword(&text[at..], word)).flatten()?;
        Some((text[..at].trim(), rest.trim()))
    })
}

fn read_line(code: &str, push: &mut impl FnMut(Token)) {
    let mut rest = code.trim();
    if let Some((label, after)) = label(rest) {
        push(Token::Label(label.to_owned()));
        rest = after.trim();
    }
    // 1行に書いた `If` の深さ。それぞれ、`Else` をもう見たかを持つ。
    let mut inline: Vec<bool> = Vec::new();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix(':') {
            rest = after.trim_start();
            continue;
        }
        if let Some(condition) = keyword(rest, "If").or_else(|| keyword(rest, "#If")) {
            let (condition, after) =
                split_at_word(condition, "Then").unwrap_or((condition.trim(), ""));
            push(Token::If(condition.to_owned()));
            if !after.is_empty() {
                inline.push(false);
            }
            rest = after;
            continue;
        }
        if let Some(condition) = keyword(rest, "ElseIf").or_else(|| keyword(rest, "#ElseIf")) {
            let (condition, after) =
                split_at_word(condition, "Then").unwrap_or((condition.trim(), ""));
            close_finished(&mut inline, push);
            push(Token::ElseIf(condition.to_owned()));
            rest = after;
            continue;
        }
        if let Some(after) = keyword(rest, "Else").or_else(|| keyword(rest, "#Else")) {
            close_finished(&mut inline, push);
            if let Some(seen) = inline.last_mut() {
                *seen = true;
            }
            push(Token::Else);
            rest = after.trim_start();
            continue;
        }
        let end = statement_end(rest, !inline.is_empty());
        push(classify(rest[..end].trim()));
        rest = rest[end..].trim_start();
    }
    inline.iter().for_each(|_| push(Token::EndIf));
}

/// 1行の中で、もう `Else` まで済んだ内側の `If` を閉じる。
fn close_finished(inline: &mut Vec<bool>, push: &mut impl FnMut(Token)) {
    while inline.last() == Some(&true) {
        inline.pop();
        push(Token::EndIf);
    }
}

/// `名前:` か、行の番号。
fn label(text: &str) -> Option<(&str, &str)> {
    let end = text.find(|c| !is_word(c)).unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    if name.is_empty() {
        return None;
    }
    if name.bytes().all(|b| b.is_ascii_digit()) {
        return Some((name, rest.strip_prefix(':').unwrap_or(rest)));
    }
    let after = rest.strip_prefix(':').filter(|after| !after.starts_with('='))?;
    const ALONE: [&str; 15] = [
        "Else",
        "Do",
        "Loop",
        "Next",
        "Wend",
        "Return",
        "Resume",
        "Stop",
        "End",
        "Beep",
        "Randomize",
        "Reset",
        "DoEvents",
        "Close",
        "Err",
    ];
    (!ALONE.iter().any(|word| word.eq_ignore_ascii_case(name))).then_some((name, after))
}

/// 1つ目の文の終わり。1行の `If` の中では、`Else` の前でも切る。
fn statement_end(text: &str, inline: bool) -> usize {
    outside_strings(text)
        .find(|&(at, c)| {
            let separator = c == ':' && !text[at + 1..].starts_with('=');
            let other = inline
                && at > 0
                && !text[..at].ends_with(|c| is_word(c) || c == '.')
                && (keyword(&text[at..], "Else").is_some()
                    || keyword(&text[at..], "ElseIf").is_some());
            separator || other
        })
        .map_or(text.len(), |(at, _)| at)
}

fn classify(text: &str) -> Token {
    let owned = |text: &str| text.trim().to_owned();
    let condition = |rest: &str| {
        let rest = rest.trim();
        let until = keyword(rest, "Until").map(|rest| (owned(rest), true));
        until.or_else(|| keyword(rest, "While").map(|rest| (owned(rest), false)))
    };
    for end in ["End Sub", "End Function", "End Property"] {
        if keywords(text, end).is_some_and(str::is_empty) {
            return Token::Finish;
        }
    }
    let closed = |words| keywords(text, words).is_some_and(str::is_empty);
    if closed("End If") || closed("EndIf") || closed("#End If") {
        return Token::EndIf;
    }
    if closed("End Select") {
        return Token::EndSelect;
    }
    if closed("End With") {
        return Token::EndWith;
    }
    if closed("Wend") {
        return Token::Loop(None);
    }
    if let Some((kind, name)) = heading(text) {
        return Token::Start(kind, name);
    }
    if let Some(rest) = keywords(text, "Select Case") {
        return Token::Select(owned(rest));
    }
    if let Some(rest) = keyword(text, "Case") {
        return Token::Case(owned(rest));
    }
    if let Some(rest) = keywords(text, "For Each") {
        return Token::ForEach(owned(rest));
    }
    if let Some(rest) = keyword(text, "For") {
        return Token::For(owned(rest));
    }
    if let Some(rest) = keyword(text, "Next") {
        return Token::Next(rest.split(',').count());
    }
    if let Some(rest) = keyword(text, "Do") {
        return Token::Do(condition(rest));
    }
    if let Some(rest) = keyword(text, "Loop") {
        return Token::Loop(condition(rest));
    }
    if let Some(rest) = keyword(text, "While") {
        return Token::Do(Some((owned(rest), false)));
    }
    if let Some(rest) = keyword(text, "With") {
        return Token::With(owned(rest));
    }
    Token::Plain(text.to_owned())
}

/// 手続きの始まりなら、種類と名前。
fn heading(text: &str) -> Option<(&'static str, String)> {
    let mut rest = text;
    while let Some(after) =
        ["Public", "Private", "Friend", "Static"].iter().find_map(|word| keyword(rest, word))
    {
        rest = after.trim_start();
    }
    let (kind, rest) = [
        ("Sub", "Sub"),
        ("Function", "Function"),
        ("Property Get", "Property Get"),
        ("Property Let", "Property Let"),
        ("Property Set", "Property Set"),
    ]
    .into_iter()
    .find_map(|(words, kind)| Some((kind, keywords(rest, words)?)))?;
    let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
    (end > 0).then(|| (kind, rest[..end].to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(code: &str) -> Vec<Token> {
        let lines: Vec<String> = code.lines().map(str::to_owned).collect();
        statements(&lines).into_iter().map(|s| s.token).collect()
    }

    fn plain(text: &str) -> Token {
        Token::Plain(text.to_owned())
    }

    fn when(text: &str) -> Token {
        Token::If(text.to_owned())
    }

    #[test]
    fn lines_comments_and_separators_are_cleaned_up() {
        let code =
            "x = \"a:b'c\" & _\n    \"d\"\"e\" ' 注釈\nFoo a:=1: y = #12:30:00 PM#\nRem 古い注釈";
        assert_eq!(
            tokens(code),
            [
                Token::Comment("注釈".to_owned()),
                plain("x = \"a:b'c\" &     \"d\"\"e\""),
                plain("Foo a:=1"),
                plain("y = #12:30:00 PM#"),
                Token::Comment("古い注釈".to_owned()),
            ]
        );
        let lines: Vec<String> = code.lines().map(str::to_owned).collect();
        assert_eq!(statements(&lines)[1].lines, 0..=1);
        assert_eq!(tokens("Open f For Input As #1: Line Input #1, s").len(), 2);
    }

    #[test]
    fn inline_ifs_become_blocks() {
        assert_eq!(
            tokens("If a Then If b Then x = 1 Else x = 2 Else x = 3: y = 1"),
            [
                when("a"),
                when("b"),
                plain("x = 1"),
                Token::Else,
                plain("x = 2"),
                Token::EndIf,
                Token::Else,
                plain("x = 3"),
                plain("y = 1"),
                Token::EndIf,
            ]
        );
        assert_eq!(
            tokens("If s = \" Then \" Then\nEnd If"),
            [when("s = \" Then \""), Token::EndIf]
        );
        assert_eq!(tokens("Else: x = 1"), [Token::Else, plain("x = 1")]);
        assert_eq!(tokens("If a Then GoTo 終了"), [when("a"), plain("GoTo 終了"), Token::EndIf]);
    }

    #[test]
    fn labels_and_procedures_are_found() {
        assert_eq!(tokens("終了:"), [Token::Label("終了".to_owned())]);
        assert_eq!(tokens("10 x = 1"), [Token::Label("10".to_owned()), plain("x = 1")]);
        assert_eq!(
            tokens("Private Static Sub 集計(a As Long)\nEnd Sub"),
            [Token::Start("Sub", "集計".to_owned()), Token::Finish]
        );
        assert_eq!(tokens("Private Declare Sub Sleep Lib \"k\" (ByVal n As Long)").len(), 1);
        assert_eq!(tokens("next i, j"), [Token::Next(2)]);
        assert_eq!(tokens("Loop Until x > 1"), [Token::Loop(Some(("x > 1".to_owned(), true)))]);
        assert_eq!(tokens("Format = 1"), [plain("Format = 1")]);
    }
}
