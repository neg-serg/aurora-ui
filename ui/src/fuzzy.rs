//! The fuzzy score the finders rank by: the one arithmetic behind every combo box.
//!
//! It began in the player's finder (a "lusty" picker's scoring), and the language list needed the
//! same word matching — a *player* crate cannot be a dependency of `runtime`, and a second copy of
//! this file would be a second opinion on what "matches". So the score lives here, where the other
//! pure text and geometry live, and the callers share it.

/// broot-style fuzzy score: `None` when the needle is not a subsequence of the haystack, otherwise
/// a score that rewards runs of adjacent characters, matches at word starts and matches near the
/// beginning of the name. Case-insensitive; the caller lowercases.
pub fn fuzzy_score(haystack: &str, needle: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    // ASCII is the overwhelmingly common case for paths and names; walk the bytes without
    // allocating a lowercase String and Vec<char> for every candidate.
    if haystack.is_ascii() && needle.is_ascii() {
        let haystack = haystack.as_bytes();
        let needle = needle.as_bytes();
        let mut score = 0i32;
        let mut at = 0usize;
        let mut previous: Option<usize> = None;
        for &want in needle {
            let want = want.to_ascii_lowercase();
            let found = haystack[at..]
                .iter()
                .position(|byte| byte.to_ascii_lowercase() == want)
                .map(|position| at + position)?;
            score += if previous.is_some_and(|p| p + 1 == found) {
                18
            } else {
                0
            };
            let boundary = found == 0
                || matches!(
                    haystack.get(found - 1).map(|byte| byte.to_ascii_lowercase()),
                    Some(b' ') | Some(b'_') | Some(b'-') | Some(b'.') | Some(b'/')
                );
            score += if boundary { 12 } else { 2 };
            score -= (found as i32).min(40) / 4;
            previous = Some(found);
            at = found + 1;
        }
        return Some(score);
    }
    let hay: Vec<char> = haystack.to_lowercase().chars().collect();
    let mut score = 0i32;
    let mut at = 0usize;
    let mut previous: Option<usize> = None;
    for want in needle.chars() {
        let found = hay[at..].iter().position(|c| *c == want).map(|p| at + p)?;
        // Adjacent to the previous hit: the run reads as one word and is what a reader aims for.
        score += if previous.is_some_and(|p| p + 1 == found) {
            18
        } else {
            0
        };
        // A match on a word boundary (`d` in `Density Signal`) is worth more than one mid-word.
        let boundary = found == 0
            || matches!(
                hay.get(found - 1),
                Some(' ') | Some('_') | Some('-') | Some('.') | Some('/')
            );
        score += if boundary { 12 } else { 2 };
        // Earlier matches beat later ones: the name's head is what the eye scans first.
        score -= (found as i32).min(40) / 4;
        previous = Some(found);
        at = found + 1;
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fuzzy_score_needs_a_subsequence_and_rewards_a_boundary() {
        assert!(fuzzy_score("Signal", "sgnl").is_some());
        assert_eq!(fuzzy_score("Signal", "xyz"), None);
        assert_eq!(fuzzy_score("Signal", ""), Some(0));
        // Case-insensitive on both sides.
        assert!(fuzzy_score("Signal", "sig").is_some());
        // A word start beats a mid-word hit: `d` in `Density Signal` scores higher than in `Widen`.
        let boundary = fuzzy_score("Density Signal", "d").expect("a d");
        let middle = fuzzy_score("Widen", "d").expect("a d");
        assert!(boundary > middle, "{boundary} vs {middle}");
        // A contiguous run beats a scattered one.
        let run = fuzzy_score("Signal", "sig").expect("a run");
        let spread = fuzzy_score("Signal", "sga").expect("scattered");
        assert!(run > spread, "{run} vs {spread}");
    }
}
