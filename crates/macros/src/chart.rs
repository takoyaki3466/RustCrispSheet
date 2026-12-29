//! 流れ図の配置。箱と線の場所だけを決め、画面と SVG の両方で同じものを使う。
//!
//! 分岐は、「いいえ」を真下、「はい」を右に出す。繰り返しは、左の線で戻り、右の線で抜ける。
//! `GoTo` など離れた所へ移るものは、線を引かずに、行き先の番号を持つ。

use std::collections::HashMap;
use std::ops::RangeInclusive;

use crate::steps::{Line, Procedure, Step, Target};

/// 箱の幅。
const WIDTH: f32 = 230.;
/// 文字の大きさと、行の高さ。
pub const FONT: f32 = 12.;
pub const LEADING: f32 = 18.;
/// 箱の内側の余白。
const PAD: f32 = 12.;
/// 縦の間。
const GAP: f32 = 28.;
/// 線と箱の横の間。
const SIDE: f32 = 26.;
const MARGIN: f32 = 24.;
/// 1つの箱にまとめる文の数。
const TOGETHER: usize = 6;
/// 1つの文に使う行の数。
const MAX_LINES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Start,
    End,
    Action,
    /// ほかの手続きを呼ぶ。
    Call,
    Choice,
    Loop,
    /// ほかの場所へ移る。
    Jump,
    /// エラーのときの行き先を決める。
    Trap,
    Label,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub kind: NodeKind,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub text: Vec<String>,
    /// 説明の番号の範囲。始まりと終わりの箱は 0。
    pub ids: RangeInclusive<usize>,
    /// モジュールの中の行。
    pub lines: RangeInclusive<usize>,
    /// 移る先の箱。
    pub target: Option<usize>,
    /// 呼び出している手続き。
    pub calls: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub points: Vec<(f32, f32)>,
    /// 「はい」「いいえ」と、その左下の場所。
    pub label: Option<(&'static str, f32, f32)>,
    /// 最後の点に、矢じりを付けるか。
    pub arrow: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chart {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub width: f32,
    pub height: f32,
}

/// 組み立てている途中の、一部分。入口は `(axis, 0)`、出口は `(axis, height)`。
#[derive(Default)]
struct Piece {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    width: f32,
    height: f32,
    axis: f32,
    /// 最後まで進むか。`GoTo` などで終われば進まない。
    goes_on: bool,
}

impl Piece {
    fn shift(&mut self, dx: f32, dy: f32) {
        for node in &mut self.nodes {
            node.x += dx;
            node.y += dy;
        }
        for edge in &mut self.edges {
            edge.points.iter_mut().for_each(|(x, y)| (*x, *y) = (*x + dx, *y + dy));
            if let Some((_, x, y)) = &mut edge.label {
                (*x, *y) = (*x + dx, *y + dy);
            }
        }
    }

    fn absorb(&mut self, mut other: Self, dx: f32, dy: f32) {
        other.shift(dx, dy);
        self.nodes.append(&mut other.nodes);
        self.edges.append(&mut other.edges);
    }

    fn line(&mut self, points: &[(f32, f32)], arrow: bool) {
        self.edges.push(Edge { points: points.to_vec(), label: None, arrow });
    }

    fn named(&mut self, points: &[(f32, f32)], arrow: bool, label: (&'static str, f32, f32)) {
        self.edges.push(Edge { points: points.to_vec(), label: Some(label), arrow });
    }
}

#[derive(Default)]
struct Drawer {
    /// 移る箱の番号と、その行き先。
    jumps: HashMap<usize, Target>,
}

pub(crate) fn draw(procedure: &Procedure) -> Chart {
    let mut drawer = Drawer::default();
    let (first, last) = (*procedure.lines.start(), *procedure.lines.end());
    let name = format!("{} {}", procedure.kind, procedure.name);
    let start = single(NodeKind::Start, &[name], 0..=0, first..=first);
    let end = single(NodeKind::End, &["終わり".to_owned()], 0..=0, last..=last);
    let mut parts = vec![start];
    parts.extend(drawer.parts(&procedure.steps));
    parts.push(end);
    let mut whole = stack(parts);
    whole.shift(MARGIN, MARGIN);
    let mut chart = Chart {
        width: whole.width + MARGIN * 2.,
        height: whole.height + MARGIN * 2.,
        nodes: whole.nodes,
        edges: whole.edges,
    };
    drawer.connect(&mut chart, procedure);
    chart
}

impl Drawer {
    /// 続く単純な文を、まとめながら並べる。
    fn parts(&mut self, steps: &[Step]) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut run: Vec<&Line> = Vec::new();
        for step in steps {
            if let Step::Plain(line) = step
                && line.calls.is_none()
            {
                run.push(line);
                if run.len() == TOGETHER {
                    out.push(together(NodeKind::Action, &std::mem::take(&mut run)));
                }
                continue;
            }
            if !run.is_empty() {
                out.push(together(NodeKind::Action, &std::mem::take(&mut run)));
            }
            match step {
                Step::Plain(line) => out.push(together(NodeKind::Call, &[line])),
                Step::Label(line, _) => out.push(together(NodeKind::Label, &[line])),
                Step::Trap(line, target) => {
                    self.jumps.insert(line.id, target.clone());
                    out.push(together(NodeKind::Trap, &[line]));
                }
                Step::Jump(line, target) => {
                    self.jumps.insert(line.id, target.clone());
                    let mut piece = together(NodeKind::Jump, &[line]);
                    piece.goes_on = false;
                    out.push(piece);
                }
                Step::Branch { arms, rest } => out.push(self.branch(arms, rest.as_ref())),
                Step::Loop { head, tested, body, tail, left } => {
                    out.push(self.repeat(head, *tested, body, tail.as_ref()));
                    // 途中で抜けた先を、箱として見せる。
                    if let Some(id) = left {
                        let end = *tail.as_ref().unwrap_or(head).lines.end();
                        let text = ["くり返しの後".to_owned()];
                        out.push(single(NodeKind::Label, &text, *id..=*id, end..=end));
                    }
                }
            }
        }
        if !run.is_empty() {
            out.push(together(NodeKind::Action, &run));
        }
        out
    }

    fn block(&mut self, steps: &[Step]) -> Piece {
        stack(self.parts(steps))
    }

    fn branch(&mut self, arms: &[(Line, Vec<Step>)], rest: Option<&(Line, Vec<Step>)>) -> Piece {
        let tests: Vec<Piece> =
            arms.iter().map(|(line, _)| together(NodeKind::Choice, &[line])).collect();
        let bodies: Vec<Piece> = arms.iter().map(|(_, body)| self.block(body)).collect();
        let other = rest.map(|(_, body)| self.block(body)).filter(|p| !p.nodes.is_empty());
        // 真下に並ぶ列と、右に並ぶ列。
        let below = tests.iter().chain(&other);
        let axis = below.clone().map(|p| p.axis).fold(0., f32::max);
        let left = below.map(|p| axis - p.axis + p.width).fold(0., f32::max);
        let column = left + SIDE;
        let body_axis = bodies.iter().map(|p| p.axis).fold(0., f32::max);
        let right = bodies.iter().map(|p| body_axis - p.axis + p.width).fold(0., f32::max);
        let rail = column + right + SIDE;

        let mut out = Piece { axis, ..Piece::default() };
        // 右の線に集まる、「はい」の側の出口。
        let mut exits = Vec::new();
        let mut y = 0.;
        let count = tests.len();
        for (index, (test, body)) in tests.into_iter().zip(bodies).enumerate() {
            let middle = y + test.height / 2.;
            let side = axis - test.axis + test.width;
            let bottom = y + test.height;
            let x = column + body_axis;
            let mut end = bottom;
            let yes = ("はい", side + 6., middle - 6.);
            if body.nodes.is_empty() {
                out.named(&[(side, middle), (rail, middle)], false, yes);
                exits.push(middle);
            } else {
                let top = middle + GAP;
                out.named(&[(side, middle), (x, middle), (x, top)], true, yes);
                end = end.max(top + body.height);
                if body.goes_on {
                    let turn = top + body.height + GAP / 2.;
                    out.line(&[(x, top + body.height), (x, turn), (rail, turn)], false);
                    exits.push(turn);
                    end = turn;
                }
                let shift = x - body.axis;
                out.absorb(body, shift, top);
            }
            let shift = axis - test.axis;
            out.absorb(test, shift, y);
            // 次の判定か、`Else` の中身か、合流まで下ろす。
            let next = end + GAP;
            let to_node = index + 1 < count || other.is_some();
            let no = ("いいえ", axis + 6., bottom + 14.);
            out.named(&[(axis, bottom), (axis, next)], to_node, no);
            y = next;
        }
        let mut goes_on = true;
        if let Some(other) = other {
            goes_on = other.goes_on;
            let (height, shift) = (other.height, axis - other.axis);
            out.absorb(other, shift, y);
            y += height;
            if !exits.is_empty() {
                if goes_on {
                    out.line(&[(axis, y), (axis, y + GAP / 2.)], false);
                }
                y += GAP / 2.;
            }
        }
        out.width = left;
        if let Some(first) = exits.first() {
            out.line(&[(rail, *first), (rail, y), (axis, y)], false);
            goes_on = true;
            out.width = rail;
        }
        out.width = out.width.max(column + right);
        out.height = y;
        out.goes_on = goes_on;
        out
    }

    fn repeat(&mut self, head: &Line, tested: bool, body: &[Step], tail: Option<&Line>) -> Piece {
        let head = together(NodeKind::Loop, &[head]);
        let body = self.block(body);
        let tail = tail.map(|line| together(NodeKind::Loop, &[line]));
        let inner = [Some(&head), Some(&body), tail.as_ref()];
        let inner = inner.into_iter().flatten();
        let axis = inner.clone().map(|p| p.axis).fold(0., f32::max) + SIDE;
        let right = inner.map(|p| axis - p.axis + p.width).fold(0., f32::max);
        let rail = right + SIDE;
        let mut out = Piece { axis, width: right, ..Piece::default() };
        let (top, head_left) = (head.height / 2., axis - head.axis);
        let head_right = head_left + head.width;
        let mut y = head.height;
        out.absorb(head, head_left, 0.);
        let mut goes_on = body.goes_on || body.nodes.is_empty();
        if !body.nodes.is_empty() {
            out.line(&[(axis, y), (axis, y + GAP)], true);
            let (height, shift) = (body.height, axis - body.axis);
            out.absorb(body, shift, y + GAP);
            y += GAP + height;
        }
        let mut leaves = false;
        if let Some(tail) = tail {
            if goes_on {
                out.line(&[(axis, y), (axis, y + GAP)], true);
            }
            let (height, x) = (tail.height, axis - tail.axis);
            let middle = y + GAP + height / 2.;
            out.absorb(tail, x, y + GAP);
            y += GAP + height;
            // 続けるときは、左の線で上へ戻る。
            out.line(&[(x, middle), (0., middle), (0., top), (head_left, top)], true);
            leaves = true;
            goes_on = false;
        }
        if goes_on {
            let turn = y + GAP / 2.;
            out.line(&[(axis, y), (axis, turn), (0., turn), (0., top), (head_left, top)], true);
            y = turn;
        }
        if tested {
            // 抜けるときは、右の線で下へ出る。
            y += GAP / 2.;
            let label = ("終わったら", head_right + 6., top - 6.);
            let points = [(head_right, top), (rail, top), (rail, y), (axis, y)];
            out.named(&points, false, label);
            out.width = rail.max(head_right + 80.);
            leaves = true;
        }
        out.height = y;
        out.goes_on = leaves;
        out
    }

    /// 移る箱に、行き先の箱の番号を入れる。
    fn connect(&self, chart: &mut Chart, procedure: &Procedure) {
        let mut labels = HashMap::new();
        find_labels(&procedure.steps, &mut labels);
        let places: HashMap<usize, usize> = chart
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| *node.ids.start() > 0)
            .map(|(at, node)| (*node.ids.start(), at))
            .collect();
        let end = chart.nodes.iter().position(|node| node.kind == NodeKind::End);
        for node in &mut chart.nodes {
            let Some(target) = self.jumps.get(node.ids.start()) else { continue };
            node.target = match target {
                Target::Label(name) => labels.get(name).and_then(|id| places.get(id)).copied(),
                Target::Left(id) => places.get(id).copied(),
                Target::End => end,
                Target::Unknown => None,
            };
        }
    }
}

fn find_labels(steps: &[Step], out: &mut HashMap<String, usize>) {
    for step in steps {
        match step {
            Step::Label(line, name) => {
                out.entry(name.clone()).or_insert(line.id);
            }
            Step::Branch { arms, rest } => {
                arms.iter().chain(rest).for_each(|(_, body)| find_labels(body, out));
            }
            Step::Loop { body, .. } => find_labels(body, out),
            _ => {}
        }
    }
}

/// 上から順に並べ、矢印でつなぐ。
fn stack(parts: Vec<Piece>) -> Piece {
    let axis = parts.iter().map(|p| p.axis).fold(0., f32::max);
    let mut out = Piece { axis, goes_on: true, ..Piece::default() };
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            if out.goes_on {
                out.line(&[(axis, out.height), (axis, out.height + GAP)], true);
            }
            out.height += GAP;
        }
        let shift = axis - part.axis;
        let (width, height, goes_on) = (part.width, part.height, part.goes_on);
        let top = out.height;
        out.absorb(part, shift, top);
        out.width = out.width.max(shift + width);
        out.height += height;
        out.goes_on = goes_on;
    }
    out
}

fn together(kind: NodeKind, all: &[&Line]) -> Piece {
    let text: Vec<String> = all.iter().map(|line| line.said.clone()).collect();
    let (Some(first), Some(last)) = (all.first(), all.last()) else { return Piece::default() };
    let lines = *first.lines.start()..=*last.lines.end();
    let mut piece = single(kind, &text, first.id..=last.id, lines);
    piece.nodes[0].calls = first.calls.clone();
    piece
}

/// 1つの箱。
fn single(
    kind: NodeKind,
    text: &[String],
    ids: RangeInclusive<usize>,
    lines: RangeInclusive<usize>,
) -> Piece {
    // 端がとがった箱は、文字の幅を狭める。
    let pad = if kind == NodeKind::Choice { PAD * 2. } else { PAD };
    let mut rows = Vec::new();
    for text in text {
        rows.extend(wrap(text, WIDTH - pad * 2.));
    }
    let widest = rows.iter().map(|row| measure(row)).fold(0., f32::max);
    let small = matches!(kind, NodeKind::Start | NodeKind::End | NodeKind::Label);
    let width = if small { (widest + pad * 2. + 8.).clamp(80., WIDTH) } else { WIDTH };
    let height = rows.len() as f32 * LEADING + PAD * 1.5;
    let node = Node {
        kind,
        x: 0.,
        y: 0.,
        width,
        height,
        text: rows,
        ids,
        lines,
        target: None,
        calls: None,
    };
    let (nodes, axis) = (vec![node], width / 2.);
    Piece { nodes, edges: Vec::new(), width, height, axis, goes_on: true }
}

/// 文字の幅の見積もり。書体によらず収まるよう、広めに取る。
fn measure(text: &str) -> f32 {
    text.chars().map(|c| if c.is_ascii() { FONT * 0.62 } else { FONT }).sum()
}

/// 幅に収まるように折り返す。長すぎる分は省く。
fn wrap(text: &str, width: f32) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut used = 0.;
    for c in text.chars().map(|c| if c.is_control() { ' ' } else { c }) {
        let next = if c.is_ascii() { FONT * 0.62 } else { FONT };
        if used + next > width {
            // 英数字の語の途中では、なるべく切らない。
            let word = |c: char| c.is_ascii_alphanumeric() || "_.\"".contains(c);
            let cut = row
                .rfind(|c| !word(c))
                .map(|at| at + row[at..].chars().next().map_or(1, char::len_utf8));
            let tail = match cut {
                Some(cut) if word(c) && measure(&row[cut..]) < width / 2. => row.split_off(cut),
                _ => String::new(),
            };
            rows.push(std::mem::replace(&mut row, tail).trim_end().to_owned());
            if rows.len() == MAX_LINES {
                if let Some(last) = rows.last_mut() {
                    last.pop();
                    last.push('…');
                }
                return rows;
            }
            used = measure(&row);
        }
        if !(row.is_empty() && c == ' ') {
            row.push(c);
            used += next;
        }
    }
    rows.push(row);
    rows
}

impl Node {
    /// 角のない、始まり・終わり・目印の形か。
    pub fn is_round(&self) -> bool {
        matches!(self.kind, NodeKind::Start | NodeKind::End | NodeKind::Label)
    }

    /// 箱の輪郭。分岐は左右をとがらせ、繰り返しは上の角を落とす。
    pub fn outline(&self) -> [(f32, f32); 6] {
        let (left, top) = (self.x, self.y);
        let (right, bottom) = (left + self.width, top + self.height);
        let middle = top + self.height / 2.;
        match self.kind {
            NodeKind::Choice => {
                let cut = 14.;
                [
                    (left, middle),
                    (left + cut, top),
                    (right - cut, top),
                    (right, middle),
                    (right - cut, bottom),
                    (left + cut, bottom),
                ]
            }
            NodeKind::Loop => {
                let cut = 10.;
                [
                    (left, top + cut),
                    (left + cut, top),
                    (right - cut, top),
                    (right, top + cut),
                    (right, bottom),
                    (left, bottom),
                ]
            }
            _ => [
                (left, top),
                (right, top),
                (right, top),
                (right, bottom),
                (left, bottom),
                (left, bottom),
            ],
        }
    }
}

impl Edge {
    /// 矢じりの三角。
    pub fn head(&self) -> Option<[(f32, f32); 3]> {
        let [.., (from_x, from_y), (x, y)] = self.points[..] else { return None };
        if !self.arrow {
            return None;
        }
        let (dx, dy) = ((x - from_x).signum(), (y - from_y).signum());
        Some(if (x - from_x).abs() > (y - from_y).abs() {
            [(x, y), (x - 7. * dx, y - 4.), (x - 7. * dx, y + 4.)]
        } else {
            [(x, y), (x - 4., y - 7. * dy), (x + 4., y - 7. * dy)]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Project;

    fn chart(code: &str) -> Chart {
        let project = Project::from_code("M", code);
        project.modules[0].procedures[0].chart().unwrap()
    }

    /// 箱どうしが重ならず、線が箱の中を通らず、すべてが図の中に収まる。
    fn check(chart: &Chart, code: &str) {
        let hits = |a: &Node, b: &Node| {
            a.x < b.x + b.width
                && b.x < a.x + a.width
                && a.y < b.y + b.height
                && b.y < a.y + a.height
        };
        for (i, a) in chart.nodes.iter().enumerate() {
            assert!(a.x >= 0. && a.y >= 0., "{code}");
            assert!(a.x + a.width <= chart.width && a.y + a.height <= chart.height, "{code}");
            assert!(chart.nodes[i + 1..].iter().all(|b| !hits(a, b)), "箱の重なり {code}\n{a:?}");
            for edge in &chart.edges {
                for pair in edge.points.windows(2) {
                    let ((x1, y1), (x2, y2)) = (pair[0], pair[1]);
                    assert!(x1 == x2 || y1 == y2, "斜めの線 {code}");
                    let through = x1.min(x2) < a.x + a.width - 1.
                        && x1.max(x2) > a.x + 1.
                        && y1.min(y2) < a.y + a.height - 1.
                        && y1.max(y2) > a.y + 1.;
                    assert!(!through, "線が箱を通る {code}\n{a:?}\n{edge:?}");
                }
            }
        }
        for (x, y) in chart.edges.iter().flat_map(|e| &e.points) {
            let inside = (0. ..=chart.width).contains(x) && (0. ..=chart.height).contains(y);
            assert!(inside, "線がはみ出す {code}");
        }
    }

    #[test]
    fn simple_statements_share_one_box() {
        let found = chart("Sub a()\nx = 1\ny = 2\nIf x Then\nz = 3\nEnd If\nEnd Sub");
        let kinds: Vec<NodeKind> = found.nodes.iter().map(|n| n.kind).collect();
        assert_eq!(kinds.iter().filter(|k| **k == NodeKind::Action).count(), 2);
        let first = found.nodes.iter().find(|n| n.kind == NodeKind::Action).unwrap();
        assert_eq!((first.lines.clone(), first.ids.clone()), (1..=2, 1..=2));
    }

    #[test]
    fn jumps_know_where_they_go() {
        let found = chart(
            "Sub a()\nOn Error GoTo 失敗\nFor i = 1 To 3\nIf i = 2 Then Exit For\nNext\n\
             Exit Sub\n失敗:\nMsgBox \"x\"\nGoTo ない\nEnd Sub",
        );
        let to = |kind, text: &str| {
            let node =
                found.nodes.iter().find(|n| n.kind == kind && n.text.concat().contains(text));
            node.unwrap().target.map(|at| found.nodes[at].text.concat())
        };
        assert_eq!(to(NodeKind::Trap, "エラー").as_deref(), Some("目印「失敗」"));
        assert_eq!(to(NodeKind::Jump, "くり返しをやめる").as_deref(), Some("くり返しの後"));
        assert_eq!(to(NodeKind::Jump, "手続きを終わる").as_deref(), Some("終わり"));
        assert_eq!(to(NodeKind::Jump, "ない"), None);
    }

    /// 乱数で作ったコードでも、配置が崩れない。
    #[test]
    fn any_nesting_is_laid_out_without_overlap() {
        fn block(dice: &mut impl FnMut(u32) -> u32, depth: u32, out: &mut String) {
            for _ in 0..dice(4) {
                let kind = if depth == 0 { dice(5) } else { dice(12) };
                let inner = |out: &mut String, dice: &mut _| block(dice, depth - 1, out);
                match kind {
                    0..=2 => out.push_str("x = Range(\"A1\").Value + 長い名前の変数\n"),
                    3 => out.push_str("Foo.Bar 1\n"),
                    4 => out.push_str("Exit Sub\n"),
                    5 | 6 => {
                        out.push_str("If x > 1 Then\n");
                        inner(out, dice);
                        for _ in 0..dice(3) {
                            out.push_str("ElseIf y Then\n");
                            inner(out, dice);
                        }
                        if dice(2) == 0 {
                            out.push_str("Else\n");
                            inner(out, dice);
                        }
                        out.push_str("End If\n");
                    }
                    7 | 8 => {
                        out.push_str("For i = 1 To 9\n");
                        inner(out, dice);
                        if dice(3) == 0 {
                            out.push_str("Exit For\n");
                        }
                        out.push_str("Next\n");
                    }
                    9 => {
                        out.push_str("Do\n");
                        inner(out, dice);
                        out.push_str(if dice(2) == 0 { "Loop\n" } else { "Loop While x\n" });
                    }
                    _ => {
                        out.push_str("Select Case x\n");
                        for n in 0..dice(4) {
                            out.push_str(&format!("Case {n}\n"));
                            inner(out, dice);
                        }
                        out.push_str("End Select\n");
                    }
                }
            }
        }
        let mut seed = 7_u32;
        let mut dice = |sides: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % sides
        };
        for _ in 0..400 {
            let mut code = "Sub a()\n".to_owned();
            block(&mut dice, 4, &mut code);
            code.push_str("End Sub");
            let found = chart(&code);
            check(&found, &code);
            assert!(found.to_svg().ends_with("</svg>\n"));
        }
    }

    #[test]
    fn long_text_is_wrapped_and_shortened() {
        assert_eq!(wrap("abc def", 200.), ["abc def"]);
        let rows = wrap(&"長い説明".repeat(100), 200.);
        assert_eq!(rows.len(), MAX_LINES);
        assert!(rows.iter().all(|row| measure(row) <= 200.) && rows[3].ends_with('…'));
        assert_eq!(wrap("値 合計 = abc.Name", 110.), ["値 合計 =", "abc.Name"]);
    }
}
