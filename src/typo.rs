//! Bounded typo-candidate generation.
//!
//! Instead of storing every SymSpell deletion variant of every word (which
//! grows quadratically with word length), the index stores a small set of
//! padded character-bigram and character-trigram hashes in FTS5 tables.//!
//! Candidate generation uses a spaced-gram guarantee. Pick `d + 1` windows
//! whose start positions are at least one gram width apart. Any single edit can
//! destroy only `w` consecutive query grams, so with `d` edits at most `d` of
//! the spaced windows are affected and at least one surviving gram must appear
//! in the candidate. Gram document frequencies are used to pick the rarest such
//! set, keeping the candidate scan small without excluding a real match.
//! Candidates are then verified with a real Levenshtein distance, so gram-hash
//! collisions can only add candidates, never false matches.
//!
//! The gram width is two for short queries and three for long ones. Trigrams are
//! only used when there are enough characters to select `d + 1` non-overlapping
//! windows, which is why the width increases at nine characters.

/// Maximum edit distance supported for queries of five or more characters.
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

/// Returns the unique 32-bit FNV-1a hashes of the padded character bigrams of
/// a folded word.
///
/// Padding with distinct start and end markers makes boundary grams
/// discriminative and preserves the property that nearby words share a gram.
pub(crate) fn bigram_keys(word: &str) -> Vec<String> {
    gram_keys(word, 2)
}

/// Returns the unique 32-bit FNV-1a hashes of the padded character trigrams of
/// a folded word.
pub(crate) fn trigram_keys(word: &str) -> Vec<String> {
    gram_keys(word, 3)
}

/// Gram width used for candidate generation. Trigrams are used only when there
/// are enough characters to select `distance_limit + 1` non-overlapping
/// trigram windows, which holds for words of nine or more characters.
pub(crate) fn gram_width(word_length: usize, distance_limit: usize) -> usize {
    if word_length >= 9 && distance_limit >= 2 {
        3
    } else {
        2
    }
}

/// Returns every padded gram of `word` in positional order, including
/// duplicates. Positions are window start offsets in the padded word.
pub(crate) fn positioned_grams(word: &str, width: usize) -> Vec<String> {
    if word.is_empty() {
        return Vec::new();
    }

    let mut characters = Vec::with_capacity(word.chars().count() + 2);
    characters.push('\u{2}');
    characters.extend(word.chars());
    characters.push('\u{3}');

    if characters.len() < width {
        return Vec::new();
    }

    (0..=characters.len() - width)
        .map(|position| hash_gram(&characters[position..position + width]))
        .collect()
}

/// Chooses up to `needed` gram positions that are at least `gap` positions
/// apart, minimising the total document frequency. Returns the selected gram
/// keys.
///
/// The spacing is what provides the correctness guarantee: `d` edits can
/// affect at most `d` windows of `gap` consecutive positions, so at least one
/// selected window survives in any word within distance `d`.
pub(crate) fn choose_spaced_grams(
    grams: &[String],
    frequencies: &[i64],
    needed: usize,
    gap: usize,
) -> Vec<String> {
    let length = grams.len();
    if needed == 0 || length < needed || gap == 0 {
        return Vec::new();
    }

    const UNREACHABLE: i64 = i64::MAX / 4;
    let mut best = vec![vec![UNREACHABLE; needed + 1]; length + 1];
    let mut take = vec![vec![false; needed + 1]; length + 1];
    best[length][0] = 0;

    for position in (0..length).rev() {
        for remaining in 0..=needed {
            // Skip this position.
            best[position][remaining] = best[position + 1][remaining];

            // Take this position, then leave a gap before the next one. The
            // last selected position needs no trailing gap.
            if remaining == 1 {
                if frequencies[position] < best[position][remaining] {
                    best[position][remaining] = frequencies[position];
                    take[position][remaining] = true;
                }
            } else if remaining > 1 {
                let next = position + gap;
                if next <= length && best[next][remaining - 1] != UNREACHABLE {
                    let cost = frequencies[position] + best[next][remaining - 1];
                    if cost < best[position][remaining] {
                        best[position][remaining] = cost;
                        take[position][remaining] = true;
                    }
                }
            }
        }
    }

    if best[0][needed] == UNREACHABLE {
        return Vec::new();
    }

    let mut selected = Vec::with_capacity(needed);
    let mut position = 0;
    let mut remaining = needed;
    while remaining > 0 && position < length {
        if take[position][remaining] {
            selected.push(grams[position].clone());
            position += gap;
            remaining -= 1;
        } else {
            position += 1;
        }
    }
    selected
}

fn gram_keys(word: &str, width: usize) -> Vec<String> {
    if word.is_empty() {
        return Vec::new();
    }

    let mut characters = Vec::with_capacity(word.chars().count() + 2);
    characters.push('\u{2}');
    characters.extend(word.chars());
    characters.push('\u{3}');

    let mut seen = std::collections::BTreeSet::new();
    for window in characters.windows(width) {
        seen.insert(hash_gram(window));
    }

    seen.into_iter().collect()
}

fn hash_gram(characters: &[char]) -> String {
    let mut hash = 0x811c_9dc5u32;
    let mut buffer = [0u8; 4];
    for character in characters {
        for byte in character.encode_utf8(&mut buffer).as_bytes() {
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
    }
    format!("{hash:08x}")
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
    fn nearby_words_share_a_bigram() {
        for (left, right) in [
            ("serendipity", "serendipitty"),
            ("kitten", "sitting"),
            ("elan", "élan"),
            ("ab", "ac"),
            ("a", "ab"),
        ] {
            let left_keys = bigram_keys(left);
            let right_keys = bigram_keys(right);
            assert!(
                left_keys.iter().any(|key| right_keys.contains(key)),
                "{left:?} and {right:?} should share a padded bigram"
            );
        }
    }

    #[test]
    fn bigrams_are_deduplicated_and_stable() {
        let keys = bigram_keys("letter");
        let mut sorted = keys.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(keys, sorted);
        assert_eq!(keys, bigram_keys("letter"));
    }

    #[test]
    fn computes_levenshtein_distance() {
        assert_eq!(levenshtein("serendipity", "serendipity"), 0);
        assert_eq!(levenshtein("serendipity", "serendipitty"), 1);
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("élan", "elan"), 1);
    }

    #[test]
    fn a_surviving_spaced_gram_is_present_for_nearby_words() {
        for (query, candidate) in [
            ("catt", "cart"),
            ("catt", "cast"),
            ("catt", "cat"),
            ("catt", "cutt"),
            ("serendipity", "serendipitty"),
            ("abcdefghi", "abcdefgxx"),
            ("abcdefghij", "xbcdefghij"),
        ] {
            let distance = levenshtein(query, candidate);
            let limit = max_edit_distance(query.chars().count());
            assert!(distance <= limit, "{query:?} to {candidate:?} within {limit}");
            let width = gram_width(query.chars().count(), limit);

            let query_grams = positioned_grams(query, width);
            let candidate_grams = if width == 3 {
                trigram_keys(candidate)
            } else {
                bigram_keys(candidate)
            }
            .into_iter()
            .collect::<std::collections::HashSet<_>>();

            // The canonical non-overlapping selection stands in for any set
            // the frequency-based chooser may produce.
            let canonical = (0..)
                .map(|index| index * width)
                .take(limit + 1)
                .filter(|position| *position < query_grams.len())
                .collect::<Vec<_>>();
            assert_eq!(canonical.len(), limit + 1);
            assert!(
                canonical
                    .iter()
                    .any(|position| candidate_grams.contains(&query_grams[*position])),
                "no spaced gram of {query:?} survived in {candidate:?}"
            );
        }
    }

    #[test]
    fn spaced_selection_prefers_rare_grams() {
        let grams = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|gram| (*gram).to_owned())
            .collect::<Vec<_>>();
        let frequencies = [100, 1, 100, 2, 100];
        let selected = choose_spaced_grams(&grams, &frequencies, 2, 2);
        assert_eq!(selected, vec!["b".to_owned(), "d".to_owned()]);
    }

    #[test]
    fn short_queries_use_one_edit() {
        assert_eq!(max_edit_distance(4), 1);
        assert_eq!(max_edit_distance(5), 2);
    }
}
