//! 関数の説明（N2）。説明の文は自分で書いたもの。
//!
//! 引数の書き方：`名前:意味` を `|` で並べる。省ける引数は `[名前]`、
//! 繰り返せる引数（最後の1つか1組）は、名前の前に `*` を付ける。

mod part1;
mod part2;
mod part3;
mod part4;

/// 目的ごとの分類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Total,
    Lookup,
    Logic,
    Text,
    Date,
    Math,
    Statistics,
    Finance,
    Array,
    Engineering,
    Information,
}

/// 関数1つの説明。
#[derive(Debug)]
pub struct Help {
    pub name: &'static str,
    /// 1行の説明。
    pub summary: &'static str,
    pub purpose: Purpose,
    args: &'static str,
    /// 探すときの言葉。空白で区切る。
    pub words: &'static str,
}

/// 引数1つの説明。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Argument {
    pub name: &'static str,
    pub meaning: &'static str,
    pub optional: bool,
    pub repeats: bool,
}

const fn f(
    name: &'static str,
    purpose: Purpose,
    summary: &'static str,
    args: &'static str,
    words: &'static str,
) -> Help {
    Help { name, summary, purpose, args, words }
}

/// すべての説明。
pub fn all() -> impl Iterator<Item = &'static Help> {
    [part1::LIST, part2::LIST, part3::LIST, part4::LIST].into_iter().flatten()
}

/// 名前の大文字と小文字は区別しない。
pub fn find(name: &str) -> Option<&'static Help> {
    all().find(|help| help.name.eq_ignore_ascii_case(name))
}

impl Purpose {
    pub const ALL: [Self; 11] = [
        Self::Total,
        Self::Lookup,
        Self::Logic,
        Self::Text,
        Self::Date,
        Self::Math,
        Self::Statistics,
        Self::Finance,
        Self::Array,
        Self::Engineering,
        Self::Information,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Total => "集計",
            Self::Lookup => "検索と参照",
            Self::Logic => "条件",
            Self::Text => "文字",
            Self::Date => "日付と時刻",
            Self::Math => "数学",
            Self::Statistics => "統計",
            Self::Finance => "お金",
            Self::Array => "配列",
            Self::Engineering => "工学",
            Self::Information => "情報",
        }
    }
}

impl Help {
    pub fn arguments(&self) -> impl Iterator<Item = Argument> {
        self.args.split('|').filter(|part| !part.is_empty()).map(|part| {
            let (name, meaning) = part.split_once(':').unwrap_or((part, ""));
            let (name, repeats) = name.strip_prefix('*').map_or((name, false), |n| (n, true));
            let inner = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
            Argument { name: inner.unwrap_or(name), meaning, optional: inner.is_some(), repeats }
        })
    }

    /// 打っている `index` 番目（0 から）の値が、`arguments()` の何番目に当たるか。
    pub fn argument_at(&self, index: usize) -> Option<usize> {
        let list: Vec<_> = self.arguments().collect();
        if index < list.len() {
            return Some(index);
        }
        let group = list.iter().filter(|argument| argument.repeats).count();
        (group > 0).then(|| list.len() - group + (index - list.len()) % group)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_usable_function_is_explained_once() {
        let known: BTreeSet<_> = crate::functions::usable().collect();
        let mut seen = BTreeSet::new();
        for help in all() {
            assert!(seen.insert(help.name), "2回ある：{}", help.name);
            assert!(!help.summary.is_empty() && !help.summary.contains('\n'), "{}", help.name);
            assert!(help.summary.chars().count() <= 40, "長い：{}", help.name);
        }
        let missing: Vec<_> = known.difference(&seen).collect();
        let extra: Vec<_> = seen.difference(&known).collect();
        assert!(missing.is_empty() && extra.is_empty(), "なし {missing:?}\n余分 {extra:?}");
    }

    #[test]
    fn arguments_match_the_counts_excel_accepts() {
        let mut wrong = Vec::new();
        for help in all() {
            let list: Vec<_> = help.arguments().collect();
            if list.iter().any(|a| a.name.is_empty() || a.meaning.is_empty()) {
                wrong.push(format!("{}：名前か意味が空", help.name));
            }
            let Some((least, most, step)) = crate::arguments::count(help.name) else { continue };
            let needed = list.iter().filter(|a| !a.optional).count();
            let group = list.iter().filter(|a| a.repeats).count();
            let tail = list.iter().rev().take_while(|a| a.repeats).count();
            let fits = needed == least
                && group == tail
                && if group == 0 { list.len() == most } else { most > list.len() && group == step };
            if !fits {
                wrong.push(format!(
                    "{}：必要{needed}・全部{}・繰り返し{group}、Excel は {least}〜{most} 刻み{step}",
                    help.name,
                    list.len()
                ));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn typed_position_follows_repeating_arguments() {
        let help = f("X", Purpose::Total, "x", "a:1|*[b]:2|*[c]:3", "");
        let at: Vec<_> = (0..6).map(|index| help.argument_at(index)).collect();
        assert_eq!(at, [Some(0), Some(1), Some(2), Some(1), Some(2), Some(1)]);
        assert_eq!(f("Y", Purpose::Total, "y", "a:1", "").argument_at(1), None);
    }
}
