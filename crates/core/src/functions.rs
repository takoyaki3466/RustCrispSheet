//! 使える関数の一覧と、名前の候補。

use formualizer::builtin_catalog;

/// 打ち始めの文字に合う関数の名前。前から一致するものだけを、名前の順で返す。
pub fn starting_with(prefix: &str, limit: usize) -> Vec<&'static str> {
    let prefix = prefix.to_ascii_uppercase();
    let mut found: Vec<_> = names().filter(|name| name.starts_with(&prefix)).collect();
    found.sort_unstable();
    found.dedup();
    found.truncate(limit);
    found
}

pub fn exists(name: &str) -> bool {
    names().any(|known| known.eq_ignore_ascii_case(name))
}

/// 打ち間違いと思われる名前に、最も近い関数。
pub fn similar(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_uppercase();
    let allowed = if name.len() <= 4 { 1 } else { 2 };
    names()
        .map(|known| (distance(&name, known), known))
        .filter(|(far, _)| *far <= allowed)
        .min()
        .map(|(_, known)| known)
}

fn names() -> impl Iterator<Item = &'static str> {
    builtin_catalog().iter().flat_map(|f| std::iter::once(f.name).chain(f.aliases.iter().copied()))
}

/// 挿入・削除・置き換え・隣どうしの入れ替えを1回と数えた隔たり。
fn distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len().abs_diff(b.len()) > 2 {
        return usize::MAX;
    }
    let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in table.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in table[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let change = usize::from(a[i - 1] != b[j - 1]);
            let mut best =
                (table[i - 1][j] + 1).min(table[i][j - 1] + 1).min(table[i - 1][j - 1] + change);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(table[i - 2][j - 2] + 1);
            }
            table[i][j] = best;
        }
    }
    table[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_functions() {
        assert!(exists("sum") && exists("VLOOKUP") && !exists("SUMM"));
        assert!(starting_with("xlo", 5).contains(&"XLOOKUP"));
        assert_eq!(starting_with("", 3).len(), 3);
        assert_eq!(similar("SUMM"), Some("SUM"));
        assert_eq!(similar("VLOKUP"), Some("VLOOKUP"));
        assert_eq!(similar("りんご"), None);
    }
}
