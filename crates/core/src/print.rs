//! 印刷の設定と、ページの割り付け（Q1）。画面にもプリンターにも依存しない。
//! 長さは、画面と同じ 1/96 インチを1とする。余白だけは、xlsx と同じインチで持つ。

use crate::Area;
use crate::address::{Axis, Pos};

/// 1インチの長さ。
pub const INCH: f32 = 96.;

/// 紙。番号は、xlsx と Windows で同じ。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub code: u32,
    pub name: &'static str,
    /// 縦に置いたときの幅と高さ（ミリ）。
    pub size: (f32, f32),
}

/// 選べる紙。
pub const PAPERS: [Paper; 8] = [
    Paper { code: 9, name: "A4", size: (210., 297.) },
    Paper { code: 8, name: "A3", size: (297., 420.) },
    Paper { code: 11, name: "A5", size: (148., 210.) },
    Paper { code: 12, name: "B4", size: (257., 364.) },
    Paper { code: 13, name: "B5", size: (182., 257.) },
    Paper { code: 43, name: "はがき", size: (100., 148.) },
    Paper { code: 1, name: "レター", size: (215.9, 279.4) },
    Paper { code: 5, name: "リーガル", size: (215.9, 355.6) },
];

/// 余白（インチ）。`header` と `footer` は、紙の端から文字までの長さ。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Margins {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    pub header: f64,
    pub footer: f64,
}

impl Margins {
    pub const NORMAL: Self = Self::new(0.7, 0.75, 0.3);
    pub const NARROW: Self = Self::new(0.25, 0.75, 0.3);
    pub const WIDE: Self = Self::new(1., 1., 0.5);

    const fn new(side: f64, ends: f64, edge: f64) -> Self {
        Self { left: side, right: side, top: ends, bottom: ends, header: edge, footer: edge }
    }
}

/// 倍率。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    /// 百分率。10〜400。
    Percent(u32),
    /// 横と縦のページ数に収める。0 は、いくつでもよい。大きくはしない。
    Fit { wide: u32, tall: u32 },
}

/// シートの印刷の設定。
#[derive(Clone, Debug, PartialEq)]
pub struct PrintSetup {
    pub paper: u32,
    pub landscape: bool,
    pub margins: Margins,
    pub scale: Scale,
    pub gridlines: bool,
    /// 行と列の見出し。
    pub headings: bool,
    pub center_across: bool,
    pub center_down: bool,
    /// 横に並ぶページを先に出す。
    pub across_first: bool,
    /// 紙の上下に出す文字。xlsx と同じ書き方（`&P` はページ番号）。
    pub header: String,
    pub footer: String,
    /// 印刷する範囲。空なら、使っている範囲。
    pub areas: Vec<Area>,
    /// 各ページで繰り返す行と列。
    pub title_rows: Option<(u32, u32)>,
    pub title_columns: Option<(u32, u32)>,
    /// この行・列の後ろで、ページを分ける。
    pub row_breaks: Vec<u32>,
    pub column_breaks: Vec<u32>,
}

impl Default for PrintSetup {
    fn default() -> Self {
        Self {
            paper: 9,
            landscape: false,
            margins: Margins::NORMAL,
            scale: Scale::Percent(100),
            gridlines: false,
            headings: false,
            center_across: false,
            center_down: false,
            across_first: false,
            header: String::new(),
            footer: String::new(),
            areas: Vec::new(),
            title_rows: None,
            title_columns: None,
            row_breaks: Vec::new(),
            column_breaks: Vec::new(),
        }
    }
}

/// ページ番号だけの下の文字。
pub const PAGE_NUMBERS: &str = "&C&P / &N";

impl PrintSetup {
    /// 紙の幅と高さ。知らない紙は A4 とみなす。
    pub fn page_size(&self) -> (f32, f32) {
        let paper = PAPERS.iter().find(|paper| paper.code == self.paper).unwrap_or(&PAPERS[0]);
        let length = |mm: f32| mm / 25.4 * INCH;
        let (width, height) = (length(paper.size.0), length(paper.size.1));
        if self.landscape { (height, width) } else { (width, height) }
    }

    /// 余白を除いた、表を描く場所の左上と大きさ。
    pub fn body(&self) -> (f32, f32, f32, f32) {
        let (width, height) = self.page_size();
        let m = self.margins;
        let length = |inch: f64| inch as f32 * INCH;
        let (x, y) = (length(m.left), length(m.top));
        let room = |all: f32, used: f64| (all - length(used)).max(INCH * 0.5);
        (x, y, room(width, m.left + m.right), room(height, m.top + m.bottom))
    }

    /// プリンターに頼む紙。大きさを知らない紙は、割り付けと合うように A4 にする。
    pub fn known_paper(&self) -> u32 {
        PAPERS.iter().find(|paper| paper.code == self.paper).unwrap_or(&PAPERS[0]).code
    }

    /// ページ番号だけを消す。ほかの文字は残す。
    pub fn remove_page_numbers(&mut self) {
        for text in [&mut self.header, &mut self.footer] {
            for part in ["&P / &N", "&P/&N", "&P ／ &N", "&P", "&N"] {
                *text = text.replace(part, "");
            }
            // 欄の印だけが残ったら、空にする。
            if sections(text).iter().all(Vec::is_empty) {
                text.clear();
            }
        }
    }

    pub fn has_page_numbers(&self) -> bool {
        [&self.header, &self.footer].iter().any(|text| {
            let parts = sections(text);
            parts.iter().any(|part| part.contains(&Piece::Page))
        })
    }

    pub fn insert_lines(&mut self, axis: Axis, at: u32, count: u32) {
        self.shift(axis, |span| insert(span, axis.limit(), at, count));
    }

    pub fn delete_lines(&mut self, axis: Axis, at: u32, count: u32) {
        self.shift(axis, |span| delete(span, axis.limit(), at, count));
    }

    fn shift(&mut self, axis: Axis, moved: impl Fn((u32, u32)) -> Option<(u32, u32)>) {
        let had = !self.areas.is_empty();
        self.areas = std::mem::take(&mut self.areas)
            .into_iter()
            .filter_map(|area| {
                let rows = (area.first.row, area.last.row);
                let columns = (area.first.column, area.last.column);
                let (rows, columns) = match axis {
                    Axis::Rows => (moved(rows)?, columns),
                    Axis::Columns => (rows, moved(columns)?),
                };
                Some(Area { first: Pos::new(rows.0, columns.0), last: Pos::new(rows.1, columns.1) })
            })
            .collect();
        debug_assert!(had || self.areas.is_empty());
        let (titles, breaks) = match axis {
            Axis::Rows => (&mut self.title_rows, &mut self.row_breaks),
            Axis::Columns => (&mut self.title_columns, &mut self.column_breaks),
        };
        *titles = titles.and_then(&moved);
        // 分け目は、すぐ後ろの行に付いて動く。
        *breaks = std::mem::take(breaks)
            .into_iter()
            .filter_map(|line| moved((line + 1, line + 1)).map(|next| next.0 - 1))
            .filter(|line| *line > 0)
            .collect();
        breaks.dedup();
    }
}

fn insert(span: (u32, u32), limit: u32, at: u32, count: u32) -> Option<(u32, u32)> {
    if span == (1, limit) {
        return Some(span);
    }
    let next = |line: u32| if line >= at { line.saturating_add(count) } else { line };
    (next(span.0) <= limit).then(|| (next(span.0), next(span.1).min(limit)))
}

fn delete(span: (u32, u32), limit: u32, at: u32, count: u32) -> Option<(u32, u32)> {
    if span == (1, limit) {
        return Some(span);
    }
    let end = at.saturating_add(count);
    let first = if span.0 < at { span.0 } else { span.0.max(end) - count };
    let last = if span.1 < at { span.1 } else { span.1.max(end - 1) - count };
    (first <= last && last > 0).then_some((first, last))
}

/// 1ページに描く行と列。隠れた行と列も、範囲には含む。
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub rows: (u32, u32),
    pub columns: (u32, u32),
    /// 先に描く、繰り返す行と列。
    pub title_rows: Option<(u32, u32)>,
    pub title_columns: Option<(u32, u32)>,
}

/// 割り付けの結果。
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub pages: Vec<Page>,
    /// 1 で、そのままの大きさ。
    pub scale: f32,
}

/// 行と列の大きさ。隠れているものは 0。
pub struct Lines<'a> {
    pub width: &'a dyn Fn(u32) -> f32,
    pub height: &'a dyn Fn(u32) -> f32,
    /// 行の見出しの幅と、列の見出しの高さ。
    pub headings: (f32, f32),
}

/// 範囲をページに分ける。
pub fn layout(setup: &PrintSetup, areas: &[Area], lines: &Lines) -> Layout {
    let seen = |first: u32, last: u32, size: &dyn Fn(u32) -> f32| -> Vec<(u32, f32)> {
        (first..=last).map(|line| (line, size(line))).filter(|(_, size)| *size > 0.).collect()
    };
    let axes: Vec<(Cut, Cut)> = areas
        .iter()
        .map(|area| {
            let (titles, all) = (setup.title_rows, lines.height);
            let rows = Cut {
                lines: seen(area.first.row, area.last.row, all),
                titles: titles.map(|(first, last)| (first, last, total(first, last, all))),
                breaks: &setup.row_breaks,
            };
            let (titles, all) = (setup.title_columns, lines.width);
            let columns = Cut {
                lines: seen(area.first.column, area.last.column, all),
                titles: titles.map(|(first, last)| (first, last, total(first, last, all))),
                breaks: &setup.column_breaks,
            };
            (rows, columns)
        })
        .filter(|(rows, columns)| !rows.lines.is_empty() && !columns.lines.is_empty())
        .collect();
    let (_, _, width, height) = setup.body();
    let headings = if setup.headings { lines.headings } else { (0., 0.) };
    let room = |percent: u32| {
        let scale = percent as f32 / 100.;
        (width / scale - headings.0, height / scale - headings.1)
    };
    let percent = match setup.scale {
        Scale::Percent(percent) => percent.clamp(10, 400),
        Scale::Fit { wide, tall } => {
            let fits = |percent: u32| {
                let (width, height) = room(percent);
                let count = |cut: &Cut, room: f32, most: u32| {
                    most == 0 || cut.split(room, true).len() <= most as usize
                };
                axes.iter()
                    .all(|(rows, columns)| count(columns, width, wide) && count(rows, height, tall))
            };
            // 収まる最も大きい倍率。小さくするほど収まる。
            let (mut good, mut bad) = (10, 101);
            while good + 1 < bad {
                let middle = (good + bad) / 2;
                if fits(middle) { good = middle } else { bad = middle }
            }
            good
        }
    };
    let fit = matches!(setup.scale, Scale::Fit { .. });
    let (width, height) = room(percent);
    let mut pages = Vec::new();
    for (rows, columns) in &axes {
        let (down, across) = (rows.split(height, fit), columns.split(width, fit));
        let page = |rows: &Part, columns: &Part| Page {
            rows: rows.lines,
            columns: columns.lines,
            title_rows: rows.titles,
            title_columns: columns.titles,
        };
        if setup.across_first {
            pages.extend(down.iter().flat_map(|row| across.iter().map(move |c| page(row, c))));
        } else {
            pages.extend(across.iter().flat_map(|c| down.iter().map(move |row| page(row, c))));
        }
    }
    Layout { pages, scale: percent as f32 / 100. }
}

fn total(first: u32, last: u32, size: &dyn Fn(u32) -> f32) -> f32 {
    // シート全体の列や行を繰り返しにしたものは、意味がないので数えない。
    if last - first > 1000 { f32::MAX } else { (first..=last).map(size).sum() }
}

/// 1つの向きの分け方。
struct Cut<'a> {
    lines: Vec<(u32, f32)>,
    titles: Option<(u32, u32, f32)>,
    breaks: &'a [u32],
}

#[derive(Clone, Copy)]
struct Part {
    lines: (u32, u32),
    titles: Option<(u32, u32)>,
}

impl Cut<'_> {
    /// `fit` のときは、手で入れた分け目を使わない（Excel と同じ）。
    fn split(&self, room: f32, fit: bool) -> Vec<Part> {
        let mut parts: Vec<Part> = Vec::new();
        let mut used = f32::MAX;
        let mut before = None;
        for &(line, size) in &self.lines {
            let forced = !fit
                && before
                    .is_some_and(|before| self.breaks.iter().any(|at| (before..line).contains(at)));
            // 計算の端数で、ちょうど収まるものを分けない。
            if forced || used + size > room + 0.01 {
                let titles = self
                    .titles
                    .filter(|(_, last, size)| line > *last && *size < room * 0.8)
                    .map(|(first, last, size)| {
                        used = size;
                        (first, last)
                    });
                if titles.is_none() {
                    used = 0.;
                }
                parts.push(Part { lines: (line, line), titles });
            }
            if let Some(part) = parts.last_mut() {
                part.lines.1 = line;
            }
            used += size;
            before = Some(line);
        }
        parts
    }
}

/// 紙の上下に出す文字の、ひとかけら。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Page,
    Pages,
    Sheet,
    File,
    Date,
    Time,
}

/// `&L`・`&C`・`&R` で分けた、左・中央・右の文字。書体などの指定は読み飛ばす。
pub fn sections(text: &str) -> [Vec<Piece>; 3] {
    let mut parts: [Vec<Piece>; 3] = Default::default();
    let mut now = 1;
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        let piece = if char != '&' {
            Piece::Text(char.to_string())
        } else {
            match chars.next() {
                Some('L') => {
                    now = 0;
                    continue;
                }
                Some('C') => {
                    now = 1;
                    continue;
                }
                Some('R') => {
                    now = 2;
                    continue;
                }
                Some('P') => Piece::Page,
                Some('N') => Piece::Pages,
                Some('A') => Piece::Sheet,
                Some('F') => Piece::File,
                Some('D') => Piece::Date,
                Some('T') => Piece::Time,
                Some('&') => Piece::Text("&".into()),
                Some('"') => {
                    chars.by_ref().find(|char| *char == '"');
                    continue;
                }
                Some('K') => {
                    // 色は6文字。
                    chars.by_ref().take(6).for_each(drop);
                    continue;
                }
                Some(digit) if digit.is_ascii_digit() => {
                    while chars.next_if(char::is_ascii_digit).is_some() {}
                    continue;
                }
                _ => continue,
            }
        };
        match (parts[now].last_mut(), piece) {
            (Some(Piece::Text(before)), Piece::Text(more)) => before.push_str(&more),
            (_, piece) => parts[now].push(piece),
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(text: &str) -> Area {
        Area::parse(text).unwrap()
    }

    /// 列は 100、行は 20。5 行目は隠れている。
    fn pages(setup: &PrintSetup, text: &str) -> (Vec<String>, f32) {
        let height = |row| if row == 5 { 0. } else { 20. };
        let lines = Lines { width: &|_| 100., height: &height, headings: (40., 20.) };
        let done = layout(setup, &[area(text)], &lines);
        let show = |page: &Page| {
            let first = Pos::new(page.rows.0, page.columns.0);
            let last = Pos::new(page.rows.1, page.columns.1);
            let titles = page.title_rows.map_or(String::new(), |(a, b)| format!(" +{a}:{b}"));
            format!("{first}:{last}{titles}")
        };
        (done.pages.iter().map(show).collect(), done.scale)
    }

    #[test]
    fn splits_down_then_across() {
        // A4 縦の中身は、幅 659、高さ 978。列は6つ、行は48まで入る。
        let mut setup = PrintSetup::default();
        let (shown, scale) = pages(&setup, "A1:H60");
        assert_eq!(shown, ["A1:F49", "A50:F60", "G1:H49", "G50:H60"]);
        assert_eq!(scale, 1.);
        setup.across_first = true;
        assert_eq!(pages(&setup, "A1:H60").0, ["A1:F49", "G1:H49", "A50:F60", "G50:H60"]);
        setup.landscape = true;
        assert_eq!(pages(&setup, "A1:H60").0.len(), 2);
        // 紙より大きい行も、1ページずつ進む。
        let lines = Lines { width: &|_| 100., height: &|_| 5000., headings: (0., 0.) };
        assert_eq!(layout(&setup, &[area("A1:A3")], &lines).pages.len(), 3);
    }

    #[test]
    fn titles_breaks_and_headings() {
        let mut setup = PrintSetup { title_rows: Some((1, 2)), ..PrintSetup::default() };
        assert_eq!(pages(&setup, "A1:A60").0, ["A1:A49", "A50:A60 +1:2"]);
        setup.row_breaks = vec![10, 70];
        assert_eq!(pages(&setup, "A1:A60").0, ["A1:A10", "A11:A56 +1:2", "A57:A60 +1:2"]);
        setup.row_breaks.clear();
        setup.headings = true;
        assert_eq!(pages(&setup, "A1:F10").0, ["A1:F10"]);
        assert_eq!(pages(&setup, "A1:G10").0, ["A1:F10", "G1:G10"]);
        assert_eq!(pages(&setup, "A5:A5").0, [""; 0]);
    }

    #[test]
    fn fits_to_pages() {
        let mut setup =
            PrintSetup { scale: Scale::Fit { wide: 1, tall: 0 }, ..PrintSetup::default() };
        let (shown, scale) = pages(&setup, "A1:J200");
        assert_eq!(scale, 0.65);
        assert!(shown.iter().all(|page| page.contains('J')) && shown.len() == 3, "{shown:?}");
        setup.scale = Scale::Fit { wide: 1, tall: 1 };
        assert_eq!(pages(&setup, "A1:J200").0, ["A1:J200"]);
        // 収まっているものを、大きくはしない。
        assert_eq!(pages(&setup, "A1:B2").1, 1.);
        // どうしても収まらないときは、最も小さい倍率で分ける。
        assert_eq!(pages(&setup, "A1:A2000").1, 0.1);
    }

    #[test]
    fn follows_inserted_and_deleted_lines() {
        let mut setup = PrintSetup {
            areas: vec![area("B2:D10"), area("F20:G30")],
            title_rows: Some((1, 2)),
            row_breaks: vec![5, 9],
            ..PrintSetup::default()
        };
        setup.insert_lines(Axis::Rows, 6, 3);
        assert_eq!(setup.areas, [area("B2:D13"), area("F23:G33")]);
        assert_eq!((setup.title_rows, setup.row_breaks.as_slice()), (Some((1, 2)), &[8, 12][..]));
        setup.delete_lines(Axis::Rows, 1, 13);
        assert_eq!(setup.areas, [area("F10:G20")]);
        assert_eq!((setup.title_rows, setup.row_breaks.len()), (None, 0));
        setup.delete_lines(Axis::Columns, 7, 1);
        assert_eq!(setup.areas, [area("F10:F20")]);
    }

    #[test]
    fn reads_headers() {
        let [left, center, right] =
            sections("&L&\"游ゴシック,太字\"&12表 &A&C&P / &N&R&K00FF00&&&D");
        assert_eq!(left, [Piece::Text("表 ".into()), Piece::Sheet]);
        assert_eq!(center, [Piece::Page, Piece::Text(" / ".into()), Piece::Pages]);
        assert_eq!(right, [Piece::Text("&".into()), Piece::Date]);
        let setup = PrintSetup { footer: PAGE_NUMBERS.into(), ..PrintSetup::default() };
        assert!(setup.has_page_numbers() && !PrintSetup::default().has_page_numbers());
    }

    #[test]
    fn only_page_numbers_are_removed() {
        let mut setup = PrintSetup {
            header: "&L社外秘&C&P&R&D".to_owned(),
            footer: PAGE_NUMBERS.to_owned(),
            paper: 70,
            ..Default::default()
        };
        setup.remove_page_numbers();
        assert!(!setup.has_page_numbers());
        assert_eq!((setup.header.as_str(), setup.footer.as_str()), ("&L社外秘&C&R&D", ""));
        assert_eq!(setup.known_paper(), 9);
    }
}
