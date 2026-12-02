//! Lightweight SymSpell-style typo support.
//!
//! Indexing stores every deletion variant of a dictionary word up to
//! [`MAX_EDIT_DISTANCE`]. A query generates its own variants and looks them up
//! in SQLite, so typo correction never needs the whole dictionary in memory.

use std::collections::BTreeSet;

/// Maximum edit distance supported by the stored delete-key index.
pub(crate) const MAX_EDIT_DISTANCE: usize = 2;

/// Number of edits searched for a given query length.
///
/// Short words allow only one edit; otherwise two edits produce too many
/// spurious matches.
pub(crate) fn max_edit_distance(query_length: usize) -> usize {
    if query_length < 5 {
        1
    } else {
        MAX_EDIT_DISTANCE
    }
}

/// Returns all unique strings obtainable by deleting up to `max_distance`
/// characters, including the original word.
pub(crate) fn deletion_keys(word: &str, max_distance: usize) -> BTreeSet<String> {
    let mut all = BTreeSet::from([word.to_owned()]);
    let mut current = all.clone();

    for _ in 0..max_distance {
        let mut next = BTreeSet::new();
        for candidate in &current {
            delete_one(candidate, &mut next);
        }
        all.extend(next.iter().cloned());
        current = next;
    }

    all
}

fn delete_one(value: &str, output: &mut BTreeSet<String>) {
    let characters: Vec<char> = value.chars().collect();
    for index in 0..characters.len() {
        let mut candidate = String::with_capacity(value.len());
        for (current, character) in characters.iter().enumerate() {
            if current != index {
                candidate.push(*character);
            }
        }
        output.insert(candidate);
    }
}

/// Character-based Levenshtein distance.
pub(crate) fn levenshtein(left: &str, right: &str) -> usize {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();

    if left.is_empty() {
        return right.len();
    }
    if right.is_empty() {
        return left.len();
    }

    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0; right.len() + 1];

    for (left_index, left_character) in left.iter().enumerate() {
        current[0] = left_index + 1;

        for (right_index, right_character) in right.iter().enumerate() {
            let substitution =
                previous[right_index] + usize::from(left_character != right_character);
            let insertion = current[right_index] + 1;
            let deletion = previous[right_index + 1] + 1;
            current[right_index + 1] = substitution.min(insertion).min(deletion);
        }

        std::mem::swap(&mut previous, &mut current);
    }

    previous[right.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_deletion_variants() {
        let keys = deletion_keys("cat", 2);

        for expected in ["cat", "at", "ct", "ca", "a", "t", "c"] {
            assert!(keys.contains(expected), "missing {expected:?}");
        }
        assert_eq!(keys.len(), 7);
    }

    #[test]
    fn computes_levenshtein_distance() {
        assert_eq!(levenshtein("serendipity", "serendipity"), 0);
        assert_eq!(levenshtein("serendipity", "serendipitty"), 1);
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("élan", "elan"), 1);
    }

    #[test]
    fn short_queries_use_one_edit() {
        assert_eq!(max_edit_distance(4), 1);
        assert_eq!(max_edit_distance(5), 2);
    }
}
