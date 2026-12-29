//! 文の並びを、分岐と繰り返しの入れ子にする。

use std::collections::HashSet;
use std::ops::RangeInclusive;

use crate::chart::{self, Chart};
use crate::project::Module;
use crate::source::{Statement, Token, keyword, keywords, statements};
use crate::words::{Context, Said, tidy};

/// 入れ子の深さの上限。流れ図にしても読めない深さで、壊れたファイルにも備える。
const MAX_DEPTH: usize = 40;
/// 1つの文の説明の長さの上限。超えたら、元のコードを見せる。
const MAX_SAID: usize = 2_000;
/// 手続きの説明の長さの合計の上限は、`ROOM + 文の数 × ROOM_EACH`。壊れたファイルで、メモリを使い切らないため。
const ROOM: usize = 100_000;
const ROOM_EACH: usize = 200;

/// 説明を付ける、1つの文。
#[derive(Clone, Debug)]
pub(crate) struct Line {
    /// 手続きの中で、上から数えた番号。
    pub id: usize,
    pub lines: RangeInclusive<usize>,
    pub said: String,
    /// 説明できたか。できなければ、`said` は元のコード。
    pub known: bool,
    /// 呼び出している手続き。
    pub calls: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum Step {
    Plain(Line),
    Branch {
        arms: Vec<(Line, Vec<Step>)>,
        /// `Else`。
        rest: Option<(Line, Vec<Step>)>,
    },
    Loop {
        head: Line,
        /// 始めの行で、繰り返すかを決めるか。
        tested: bool,
        body: Vec<Step>,
        /// 1回の終わりに決める条件。
        tail: Option<Line>,
        /// 途中で抜けた先の番号。
        left: Option<usize>,
    },
    /// ほかの場所へ移る。続きは実行しない。
    Jump(Line, Target),
    /// エラーのときに移る場所を決める。
    Trap(Line, Target),
    Label(Line, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Label(String),
    /// 抜けた先（`Step::Loop::left` の番号）。
    Left(usize),
    /// 手続きの終わり。
    End,
    /// 場所を決められない（`Resume` など）。
    Unknown,
}

/// 説明の一覧の1行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Story {
    /// 流れ図の箱と対応する番号。
    pub id: usize,
    pub depth: usize,
    pub text: String,
    /// `false` なら、説明できないので元のコードを出している。
    pub known: bool,
    pub lines: RangeInclusive<usize>,
}

#[derive(Clone, Debug)]
pub struct Procedure {
    pub name: String,
    /// `Sub`・`Function`・`Property Get` など。
    pub kind: &'static str,
    /// モジュールの中の行。
    pub lines: RangeInclusive<usize>,
    pub story: Vec<Story>,
    /// 流れ図にできないわけ。
    pub trouble: Option<&'static str>,
    pub(crate) steps: Vec<Step>,
}

impl Procedure {
    /// 流れ図。作れなければ `None`。
    pub fn chart(&self) -> Option<Chart> {
        self.trouble.is_none().then(|| chart::draw(self))
    }
}

/// すべてのモジュールの手続きを読む。
pub(crate) fn fill(modules: &mut [Module]) {
    let read: Vec<Vec<Statement>> =
        modules.iter().map(|module| statements(&module.lines)).collect();
    let mut names = HashSet::new();
    for (module, all) in modules.iter().zip(&read) {
        // `モジュール.手続き` の形の、前の部分。
        names.insert(format!("{}.", module.name.to_lowercase()));
        for statement in all {
            if let Token::Start(_, name) = &statement.token {
                names.insert(name.to_lowercase());
            }
        }
    }
    for (module, all) in modules.iter_mut().zip(read) {
        let mut open: Option<(usize, &'static str, String, usize)> = None;
        for (at, statement) in all.iter().enumerate() {
            match &statement.token {
                Token::Start(kind, name) => {
                    open = Some((at + 1, kind, name.clone(), *statement.lines.start()));
                }
                Token::Finish => {
                    let Some((from, kind, name, first)) = open.take() else { continue };
                    let lines = first..=*statement.lines.end();
                    module.procedures.push(procedure(&all[from..at], (kind, name, lines), &names));
                }
                _ => {}
            }
        }
    }
}

fn procedure(
    all: &[Statement],
    (kind, name, lines): (&'static str, String, RangeInclusive<usize>),
    names: &HashSet<String>,
) -> Procedure {
    let mut reader = Reader {
        context: Context { procedures: names, with: None },
        frames: vec![Frame::new(Block::Top)],
        withs: Vec::new(),
        next: 0,
        room: ROOM + all.len() * ROOM_EACH,
    };
    let mut trouble = None;
    for statement in all {
        if let Err(why) = reader.read(statement) {
            trouble = Some(why);
            break;
        }
    }
    if trouble.is_none() && reader.frames.len() != 1 {
        trouble = Some(UNPAIRED);
    }
    let mut steps = if trouble.is_some() {
        Vec::new()
    } else {
        reader.frames.pop().map(|frame| frame.steps).unwrap_or_default()
    };
    settle(&mut steps, &labels(all));
    let mut story = Vec::new();
    tell(&steps, 0, &mut story);
    Procedure { name, kind, lines, story, trouble, steps }
}

const UNPAIRED: &str = "始まりと終わりの対応が取れないため、流れ図にできません";
const TOO_DEEP: &str = "入れ子が深すぎるか、式が長すぎるため、流れ図にできません";

fn labels(all: &[Statement]) -> HashSet<String> {
    let name = |s: &Statement| match &s.token {
        Token::Label(name) => Some(name.to_lowercase()),
        _ => None,
    };
    all.iter().filter_map(name).collect()
}

/// ない場所へ移る文は、行き先を決めない。
fn settle(steps: &mut [Step], labels: &HashSet<String>) {
    for step in steps {
        match step {
            Step::Jump(_, target) | Step::Trap(_, target) => {
                if matches!(target, Target::Label(name) if !labels.contains(name)) {
                    *target = Target::Unknown;
                }
            }
            Step::Branch { arms, rest } => {
                arms.iter_mut().for_each(|(_, body)| settle(body, labels));
                if let Some((_, body)) = rest {
                    settle(body, labels);
                }
            }
            Step::Loop { body, .. } => settle(body, labels),
            Step::Plain(_) | Step::Label(..) => {}
        }
    }
}

enum Block {
    Top,
    If,
    /// 比べるもの。
    Select(String),
    /// `For` か。抜けた先の番号を持つ。
    Loop {
        counted: bool,
        head: Line,
        tested: bool,
        left: Option<usize>,
    },
}

struct Frame {
    block: Block,
    steps: Vec<Step>,
    arms: Vec<(Line, Vec<Step>)>,
    /// 今読んでいる分岐の条件。
    arm: Option<Line>,
    /// 今読んでいる分岐が `Else` か。
    last: bool,
}

impl Frame {
    fn new(block: Block) -> Self {
        Self { block, steps: Vec::new(), arms: Vec::new(), arm: None, last: false }
    }
}

struct Reader<'a> {
    context: Context<'a>,
    frames: Vec<Frame>,
    withs: Vec<Option<String>>,
    next: usize,
    /// 説明に使える、残りの長さ。
    room: usize,
}

type Read = std::result::Result<(), &'static str>;

impl Reader<'_> {
    fn top(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("一番外側は、読み終わるまで閉じない")
    }

    fn line(&mut self, from: &Statement, said: Option<String>, code: &str) -> Line {
        self.next += 1;
        let said = said.filter(|said| said.len() <= MAX_SAID.min(self.room));
        let known = said.is_some();
        let said = said.map(|said| tidy(&said)).unwrap_or_else(|| {
            let code = code.split_whitespace().collect::<Vec<_>>().join(" ");
            if code.len() <= self.room { code } else { code.chars().take(40).collect() }
        });
        self.room = self.room.saturating_sub(said.len());
        Line { id: self.next, lines: from.lines.clone(), said, known, calls: None }
    }

    fn open(&mut self, block: Block) -> Read {
        if self.frames.len() > MAX_DEPTH {
            return Err(TOO_DEEP);
        }
        self.frames.push(Frame::new(block));
        Ok(())
    }

    fn read(&mut self, statement: &Statement) -> Read {
        match &statement.token {
            Token::Comment(_) => {}
            Token::If(condition) => {
                let said = self.context.condition(condition).map(|said| format!("{said}か"));
                let line = self.line(statement, said, &format!("If {condition}"));
                self.open(Block::If)?;
                self.top().arm = Some(line);
            }
            Token::ElseIf(condition) => {
                let said = self.context.condition(condition).map(|said| format!("{said}か"));
                let line = self.line(statement, said, &format!("ElseIf {condition}"));
                self.next_arm(line, false, |block| matches!(block, Block::If))?;
            }
            Token::Else => {
                let line = self.line(statement, Some("どれでもないとき".to_owned()), "");
                self.next_arm(line, true, |block| matches!(block, Block::If))?;
            }
            Token::EndIf => self.close_branch(|block| matches!(block, Block::If))?,
            Token::Select(subject) if subject.len() > MAX_SAID => return Err(TOO_DEEP),
            Token::Select(subject) => self.open(Block::Select(subject.clone()))?,
            Token::Case(text) => {
                let Block::Select(subject) = &self.top().block else { return Err(UNPAIRED) };
                let subject = subject.clone();
                let other = text.eq_ignore_ascii_case("Else");
                let line = if other {
                    self.line(statement, Some("どれでもないとき".to_owned()), "")
                } else {
                    // 値は分岐のたびに読むので、説明を足せなくなったら読まない。
                    let said =
                        if self.room < MAX_SAID { None } else { self.context.case(&subject, text) };
                    let said = said.map(|said| format!("{said} か"));
                    self.line(statement, said, &format!("{subject}：Case {text}"))
                };
                self.next_arm(line, other, |block| matches!(block, Block::Select(_)))?;
            }
            Token::EndSelect => self.close_branch(|block| matches!(block, Block::Select(_)))?,
            Token::For(text) => {
                let said = self.context.counting(text);
                let head = self.line(statement, said, &format!("For {text}"));
                self.open(Block::Loop { counted: true, head, tested: true, left: None })?;
            }
            Token::ForEach(text) => {
                let said = self.context.each(text);
                let head = self.line(statement, said, &format!("For Each {text}"));
                self.open(Block::Loop { counted: true, head, tested: true, left: None })?;
            }
            Token::Next(count) => {
                for _ in 0..*count {
                    self.close_loop(true, None)?;
                }
            }
            Token::Do(condition) => {
                let head = match condition {
                    Some(found) => self.repeat(statement, found, "Do"),
                    None => self.line(statement, Some("ここからくり返す".to_owned()), ""),
                };
                let tested = condition.is_some();
                self.open(Block::Loop { counted: false, head, tested, left: None })?;
            }
            Token::Loop(condition) => {
                let tail = condition.as_ref().map(|found| self.repeat(statement, found, "Loop"));
                self.close_loop(false, tail)?;
            }
            Token::With(text) => {
                if self.withs.len() == MAX_DEPTH {
                    return Err(TOO_DEEP);
                }
                // 中の `.` のたびにくり返すので、長ければ元のコードのままにする。
                let target = self.context.target(text).filter(|said| said.len() <= MAX_SAID);
                let said = target.as_ref().map(|target| format!("ここからは {target} を扱う"));
                let line = self.line(statement, said, &format!("With {text}"));
                self.top().steps.push(Step::Plain(line));
                self.withs.push(std::mem::replace(&mut self.context.with, target));
            }
            Token::EndWith => self.context.with = self.withs.pop().ok_or(UNPAIRED)?,
            Token::Label(name) => {
                let line = self.line(statement, Some(format!("目印「{name}」")), "");
                self.top().steps.push(Step::Label(line, name.to_lowercase()));
            }
            Token::Plain(text) => self.plain(statement, text)?,
            // 手続きの中に、別の手続きの始まりはない。
            Token::Start(..) | Token::Finish => return Err(UNPAIRED),
        }
        Ok(())
    }

    /// `Do`・`Loop` の条件。
    fn repeat(&mut self, from: &Statement, (text, until): &(String, bool), word: &str) -> Line {
        let after = if *until { "になるまで" } else { "の間" };
        let said =
            self.context.condition(text).map(|said| format!("「{}」{after}くり返す", tidy(&said)));
        let how = if *until { "Until" } else { "While" };
        self.line(from, said, &format!("{word} {how} {text}"))
    }

    fn next_arm(&mut self, line: Line, last: bool, fits: impl Fn(&Block) -> bool) -> Read {
        let frame = self.top();
        if !fits(&frame.block) || frame.last {
            return Err(UNPAIRED);
        }
        let body = std::mem::take(&mut frame.steps);
        match frame.arm.replace(line) {
            Some(arm) => frame.arms.push((arm, body)),
            // `Select Case` と最初の `Case` の間には、文を書けない。
            None if !body.is_empty() => return Err(UNPAIRED),
            None => {}
        }
        frame.last = last;
        Ok(())
    }

    fn close_branch(&mut self, fits: impl Fn(&Block) -> bool) -> Read {
        if !fits(&self.top().block) {
            return Err(UNPAIRED);
        }
        let mut frame = self.frames.pop().ok_or(UNPAIRED)?;
        let mut rest = None;
        if let Some(arm) = frame.arm.take() {
            if frame.last {
                rest = Some((arm, frame.steps));
            } else {
                frame.arms.push((arm, frame.steps));
            }
        }
        match (frame.arms.is_empty(), rest) {
            // `Case Else` だけなら、分かれない。
            (true, Some((_, body))) => self.top().steps.extend(body),
            (true, None) => {}
            (false, rest) => self.top().steps.push(Step::Branch { arms: frame.arms, rest }),
        }
        Ok(())
    }

    fn close_loop(&mut self, wanted: bool, tail: Option<Line>) -> Read {
        let frame = self.frames.pop().ok_or(UNPAIRED)?;
        let Block::Loop { counted, head, tested, left } = frame.block else {
            return Err(UNPAIRED);
        };
        if counted != wanted || self.frames.is_empty() {
            return Err(UNPAIRED);
        }
        self.top().steps.push(Step::Loop { head, tested, body: frame.steps, tail, left });
        Ok(())
    }

    fn plain(&mut self, statement: &Statement, text: &str) -> Read {
        if let Some((said, target)) = self.jump(text)? {
            let line = self.line(statement, said, text);
            self.top().steps.push(Step::Jump(line, target));
            return Ok(());
        }
        if let Some(rest) = keywords(text, "On Error") {
            let (said, target) = trap(rest);
            let line = self.line(statement, said, text);
            self.top().steps.push(match target {
                Some(target) => Step::Trap(line, target),
                None => Step::Plain(line),
            });
            return Ok(());
        }
        let Said { text: said, calls } = self.context.statement(text);
        let mut line = self.line(statement, said, text);
        line.calls = calls;
        self.top().steps.push(Step::Plain(line));
        Ok(())
    }

    /// ほかへ移る文なら、説明と行き先。
    fn jump(&mut self, text: &str) -> Result<Option<(Option<String>, Target)>, &'static str> {
        let said = |said: &str| Some(said.to_owned());
        if let Some(name) = keyword(text, "GoTo").or_else(|| keywords(text, "Go To")) {
            let name = name.trim();
            return Ok(Some((
                Some(format!("「{name}」へ移る")),
                Target::Label(name.to_lowercase()),
            )));
        }
        if let Some(what) = keyword(text, "Exit") {
            let counted = match what.trim().to_lowercase().as_str() {
                "sub" | "function" | "property" => {
                    return Ok(Some((said("手続きを終わる"), Target::End)));
                }
                "for" => true,
                "do" => false,
                _ => return Err(UNPAIRED),
            };
            // 外側のすぐ近くの、同じ種類の繰り返しを抜ける。
            self.next += 1;
            let mark = self.next;
            let found = self.frames.iter_mut().rev().find_map(|frame| match &mut frame.block {
                Block::Loop { counted: c, left, .. } if *c == counted => Some(left),
                _ => None,
            });
            let left = *found.ok_or(UNPAIRED)?.get_or_insert(mark);
            return Ok(Some((said("くり返しをやめる"), Target::Left(left))));
        }
        if text.eq_ignore_ascii_case("End") {
            return Ok(Some((said("すべてのマクロを終わる"), Target::End)));
        }
        if text.eq_ignore_ascii_case("Return") {
            return Ok(Some((said("GoSub の次へ戻る"), Target::Unknown)));
        }
        if let Some(to) = keyword(text, "Resume") {
            let to = to.trim();
            return Ok(Some(match to.to_lowercase().as_str() {
                "" | "0" => (said("エラーが起きた文から、やり直す"), Target::Unknown),
                "next" => (said("エラーが起きた文の次から、続ける"), Target::Unknown),
                name => (Some(format!("「{to}」から続ける")), Target::Label(name.to_owned())),
            }));
        }
        Ok(None)
    }
}

fn trap(rest: &str) -> (Option<String>, Option<Target>) {
    if keywords(rest, "Resume Next").is_some() {
        return (Some("この後は、エラーが起きても次の文へ進む".to_owned()), None);
    }
    let Some(name) = keyword(rest, "GoTo").map(str::trim) else { return (None, None) };
    match name {
        "0" => (Some("エラーの扱いを、元に戻す".to_owned()), None),
        "-1" => (Some("起きたエラーを、片付ける".to_owned()), None),
        _ => (
            Some(format!("この後にエラーが起きたら、「{name}」へ移る")),
            Some(Target::Label(name.to_lowercase())),
        ),
    }
}

/// 説明の一覧にする。
fn tell(steps: &[Step], depth: usize, out: &mut Vec<Story>) {
    let add = |line: &Line, depth, out: &mut Vec<Story>| {
        let (id, text, known) = (line.id, line.said.clone(), line.known);
        out.push(Story { id, depth, text, known, lines: line.lines.clone() });
    };
    for step in steps {
        match step {
            Step::Plain(line)
            | Step::Jump(line, _)
            | Step::Trap(line, _)
            | Step::Label(line, _) => add(line, depth, out),
            Step::Branch { arms, rest } => {
                for (line, body) in arms.iter().chain(rest) {
                    add(line, depth, out);
                    tell(body, depth + 1, out);
                }
            }
            Step::Loop { head, body, tail, .. } => {
                add(head, depth, out);
                tell(body, depth + 1, out);
                if let Some(line) = tail {
                    add(line, depth, out);
                }
            }
        }
    }
}
