//! Small fuzzy matcher: case-insensitive subsequence with bonuses for
//! consecutive matches, word starts and prefixes.

/// Returns (score, matched char indices) or None if `pattern` doesn't match.
pub fn fuzzy_match(pattern: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let pattern: Vec<char> = pattern
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if pattern.is_empty() {
        return Some((0, vec![]));
    }
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();

    let mut indices = Vec::with_capacity(pattern.len());
    let mut score = 0i32;
    let mut pi = 0;
    let mut prev: Option<usize> = None;
    for (i, &c) in lower.iter().enumerate() {
        if pi < pattern.len() && c == pattern[pi] {
            let word_start =
                i == 0 || !chars[i - 1].is_alphanumeric() || (chars[i].is_uppercase() && chars[i - 1].is_lowercase());
            score += 10;
            if word_start {
                score += 8;
            }
            if i == 0 {
                score += 6;
            }
            if let Some(p) = prev {
                if p + 1 == i {
                    score += 12;
                } else {
                    score -= (i - p - 1).min(8) as i32;
                }
            }
            indices.push(i);
            prev = Some(i);
            pi += 1;
        }
    }
    if pi < pattern.len() {
        return None;
    }
    score -= (chars.len() as i32 - pattern.len() as i32).min(20) / 4;
    Some((score, indices))
}

/// Filter and rank items by `pattern`. Returns (item index, matched indices).
pub fn rank<'a>(pattern: &str, items: impl Iterator<Item = &'a str>) -> Vec<(usize, Vec<usize>)> {
    let mut scored: Vec<(i32, usize, Vec<usize>)> = items
        .enumerate()
        .filter_map(|(i, s)| fuzzy_match(pattern, s).map(|(sc, ix)| (sc, i, ix)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, i, ix)| (i, ix)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_subsequence() {
        assert!(fuzzy_match("nt", "New tab").is_some());
        assert!(fuzzy_match("xyz", "New tab").is_none());
        assert_eq!(fuzzy_match("", "anything").unwrap().0, 0);
    }

    #[test]
    fn prefers_word_starts_and_consecutive() {
        let items = ["Restart tab", "Next tab", "New tab"];
        let r = rank("newt", items.iter().copied());
        assert_eq!(items[r[0].0], "New tab");
        let r = rank("set", ["Settings", "Restart tab"].iter().copied());
        assert_eq!(r[0].0, 0);
    }
}
