//! Deterministic dictionary search.
//!
//! Results are assembled in priority order: exact word, exact synonym or
//! antonym, word prefix, fuzzy word, then full-text. Each entry appears at most
//! once, under the strongest matching rule.

use std::collections::HashSet;
use std::fmt;

use rusqlite::{OptionalExtension, params};

use crate::entry::{Entry, fold_word};
use crate::store::{self, Store, StoreError};
use crate::typo::{
    choose_spaced_grams, gram_width, levenshtein, max_edit_distance, positioned_grams,
};

const MAX_RESULTS: usize = 100;
const MAX_CORRECTIONS: usize = 5;
const MAX_TYPO_CANDIDATES: usize = 500;
const MAX_TYPO_QUERY_CHARS: usize = 32;
const MAX_FTS_TOKENS: usize = 16;

/// How an entry matched a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchKind {
    Exact,
    Synonym,
    Antonym,
    Prefix,
    Fuzzy,
    Text,
}

impl MatchKind {
    /// Short human-readable label for interfaces.
    pub fn label(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Synonym => "synonym",
            Self::Antonym => "antonym",
            Self::Prefix => "prefix",
            Self::Fuzzy => "fuzzy",
            Self::Text => "definition",
        }
    }
}

impl fmt::Display for MatchKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// One search result. The full entry is included so callers need no second
/// query to render a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub entry: Entry,
    pub kind: MatchKind,
}

/// A possible spelling correction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Correction {
    pub word: String,
    pub distance: usize,
}

/// Search results plus optional spelling suggestions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
    pub corrections: Vec<Correction>,
}

/// Search and autocomplete facade over a [`Store`].
pub struct SearchEngine<'store> {
    store: &'store Store,
}

impl<'store> SearchEngine<'store> {
    pub fn new(store: &'store Store) -> Self {
        Self { store }
    }

    /// Searches for `query`, returning at most `limit` unique entries.
    ///
    /// An empty query produces an empty response. `limit` is clamped to
    /// `1..=100`.
    pub fn search(&self, query: &str, limit: usize) -> Result<SearchResponse, StoreError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(SearchResponse::default());
        }

        let limit = limit.clamp(1, MAX_RESULTS);
        let folded = fold_word(query);
        let connection = self.store.connection();
        let mut seen = HashSet::new();
        let mut response = SearchResponse::default();

        let exact_id = store::find_id_by_word(connection, &folded)?;
        if let Some(id) = exact_id {
            push_entry(
                connection,
                id,
                MatchKind::Exact,
                &mut seen,
                &mut response.hits,
                limit,
            )?;
        }

        self.add_relation_hits(&folded, &mut seen, &mut response.hits, limit)?;

        if response.hits.len() < limit {
            for id in self.prefix_ids(&folded, limit)? {
                push_entry(
                    connection,
                    id,
                    MatchKind::Prefix,
                    &mut seen,
                    &mut response.hits,
                    limit,
                )?;
            }
        }

        if exact_id.is_none() && response.hits.is_empty() {
            let candidates = self.typo_candidates(&folded)?;
            response.corrections = candidates
                .iter()
                .take(MAX_CORRECTIONS)
                .map(|candidate| Correction {
                    word: candidate.word.clone(),
                    distance: candidate.distance,
                })
                .collect();

            for candidate in candidates {
                push_entry(
                    connection,
                    candidate.id,
                    MatchKind::Fuzzy,
                    &mut seen,
                    &mut response.hits,
                    limit,
                )?;
            }
        }

        if response.hits.len() < limit
            && let Some(fts_query) = fts_query(query)
        {
            for id in self.text_ids(&fts_query, limit)? {
                push_entry(
                    connection,
                    id,
                    MatchKind::Text,
                    &mut seen,
                    &mut response.hits,
                    limit,
                )?;
            }
        }

        Ok(response)
    }

    /// Returns dictionary words that begin with `prefix`, ordered
    /// alphabetically.
    pub fn autocomplete(&self, prefix: &str, limit: usize) -> Result<Vec<String>, StoreError> {
        let folded = fold_word(prefix);
        if folded.is_empty() {
            return Ok(Vec::new());
        }

        let limit = limit.clamp(1, MAX_RESULTS);
        let upper = prefix_upper_bound(&folded);
        let mut statement = self.store.connection().prepare_cached(
            "SELECT word
             FROM entries
             WHERE word_folded >= ?1 AND word_folded < ?2
             ORDER BY word_folded, id
             LIMIT ?3",
        )?;
        let rows = statement.query_map(params![folded, upper, limit as i64], |row| row.get(0))?;

        let mut words = Vec::new();
        for row in rows {
            words.push(row?);
        }
        Ok(words)
    }

    /// Returns an exact entry by word, ignoring case.
    pub fn lookup(&self, word: &str) -> Result<Option<Entry>, StoreError> {
        let folded = fold_word(word);
        let Some(id) = store::find_id_by_word(self.store.connection(), &folded)? else {
            return Ok(None);
        };
        store::load_entry(self.store.connection(), id)
    }

    fn add_relation_hits(
        &self,
        folded: &str,
        seen: &mut HashSet<i64>,
        hits: &mut Vec<SearchHit>,
        limit: usize,
    ) -> Result<(), StoreError> {
        for (kind, match_kind) in [
            ("synonym", MatchKind::Synonym),
            ("antonym", MatchKind::Antonym),
        ] {
            let remaining = limit.saturating_sub(hits.len());
            if remaining == 0 {
                break;
            }

            let ids = {
                // The composite `(folded, kind, entry_id)` index satisfies the
                // equality filter and the deterministic ordering without a
                // temporary sort.
                let mut statement = self.store.connection().prepare_cached(
                    "SELECT DISTINCT entry_id
                     FROM entry_terms
                     WHERE folded = ?1 AND kind = ?2
                     ORDER BY entry_id
                     LIMIT ?3",
                )?;
                statement
                    .query_map(params![folded, kind, remaining as i64], |row| {
                        row.get::<_, i64>(0)
                    })?
                    .collect::<Result<Vec<_>, _>>()?
            };

            for id in ids {
                push_entry(
                    self.store.connection(),
                    id,
                    match_kind,
                    seen,
                    hits,
                    limit,
                )?;
            }
        }

        Ok(())
    }

    fn prefix_ids(&self, folded: &str, limit: usize) -> Result<Vec<i64>, StoreError> {
        let upper = prefix_upper_bound(folded);
        let mut statement = self.store.connection().prepare_cached(
            "SELECT id
             FROM entries
             WHERE word_folded >= ?1 AND word_folded < ?2
             ORDER BY word_folded, id
             LIMIT ?3",
        )?;
        let rows =
            statement.query_map(params![folded, upper, (limit + 1) as i64], |row| row.get(0))?;

        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }

    fn text_ids(&self, fts_query: &str, limit: usize) -> Result<Vec<i64>, StoreError> {
        let mut statement = self.store.connection().prepare_cached(
            "SELECT rowid
             FROM entry_fts
             WHERE entry_fts MATCH ?1
             ORDER BY bm25(entry_fts), rowid
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![fts_query, (limit * 2) as i64], |row| row.get(0))?;

        let mut ids = Vec::new();
        for row in rows {
            ids.push(row?);
        }
        Ok(ids)
    }

    fn typo_candidates(&self, folded: &str) -> Result<Vec<Candidate>, StoreError> {
        if folded.contains(char::is_whitespace) {
            return Ok(Vec::new());
        }

        let query_length = folded.chars().count();
        if !(2..=MAX_TYPO_QUERY_CHARS).contains(&query_length) {
            return Ok(Vec::new());
        }

        let distance_limit = max_edit_distance(query_length);
        let width = gram_width(query_length, distance_limit);
        let grams = positioned_grams(folded, width);
        if grams.is_empty() {
            return Ok(Vec::new());
        }

        let index_table = if width == 3 {
            "typo_trigrams"
        } else {
            "typo_grams"
        };
        let vocab_table = if width == 3 {
            "typo_trigram_vocab"
        } else {
            "typo_gram_vocab"
        };
        let connection = self.store.connection();

        // Look up each gram's document frequency so the spaced selection can
        // prefer rare grams and keep the candidate scan small.
        let mut frequencies = Vec::with_capacity(grams.len());
        {
            let sql = format!("SELECT doc FROM {vocab_table} WHERE term = ?1");
            let mut statement = connection.prepare_cached(&sql)?;
            for gram in &grams {
                let count: Option<i64> = statement
                    .query_row([gram], |row| row.get(0))
                    .optional()?;
                frequencies.push(count.unwrap_or(0));
            }
        }

        // `distance_limit + 1` non-overlapping grams guarantee that at least one
        // survives any match within the edit distance. The selected grams are
        // only a filter; Levenshtein below decides the real result.
        let selected = choose_spaced_grams(
            &grams,
            &frequencies,
            distance_limit + 1,
            width,
        );
        if selected.is_empty() {
            return Ok(Vec::new());
        }

        let minimum_length = query_length.saturating_sub(distance_limit) as i64;
        let maximum_length = (query_length + distance_limit) as i64;
        let expression = selected.join(" OR ");
        let sql = format!(
            "SELECT e.id, e.word, e.word_folded
             FROM {index_table}
             JOIN entries AS e ON e.id = {index_table}.rowid
             WHERE {index_table} MATCH ?1
               AND length(e.word_folded) BETWEEN ?2 AND ?3"
        );
        let mut statement = connection.prepare_cached(&sql)?;
        let rows = statement.query_map(
            params![expression, minimum_length, maximum_length],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?;

        let mut candidates = Vec::new();
        for row in rows {
            let (id, word, candidate_folded) = row?;
            let distance = levenshtein(folded, &candidate_folded);
            if distance <= distance_limit {
                candidates.push(Candidate {
                    id,
                    word,
                    folded: candidate_folded,
                    distance,
                });
            }
        }

        candidates.sort_by(|left, right| {
            left.distance
                .cmp(&right.distance)
                .then_with(|| left.folded.cmp(&right.folded))
                .then_with(|| left.id.cmp(&right.id))
        });
        candidates.truncate(MAX_TYPO_CANDIDATES);
        Ok(candidates)
    }
}

fn push_entry(
    connection: &rusqlite::Connection,
    id: i64,
    kind: MatchKind,
    seen: &mut HashSet<i64>,
    hits: &mut Vec<SearchHit>,
    limit: usize,
) -> Result<(), StoreError> {
    if hits.len() >= limit || !seen.insert(id) {
        return Ok(());
    }

    if let Some(entry) = store::load_entry(connection, id)? {
        hits.push(SearchHit { entry, kind });
    }
    Ok(())
}

fn prefix_upper_bound(prefix: &str) -> String {
    let mut upper = prefix.to_owned();
    upper.push(char::MAX);
    upper
}

/// Converts free text into a safe FTS5 query with prefix matching on every
/// token. This enables partial-word definition search without exposing FTS
/// operators to end users.
fn fts_query(query: &str) -> Option<String> {
    let tokens = query
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .take(MAX_FTS_TOKENS)
        .map(|token| format!("\"{token}\"*"))
        .collect::<Vec<_>>();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

struct Candidate {
    id: i64,
    word: String,
    folded: String,
    distance: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_safe_prefix_queries() {
        assert_eq!(
            fts_query("fortune; discovery!"),
            Some("\"fortune\"* AND \"discovery\"*".to_owned())
        );
        assert_eq!(fts_query(" \t "), None);
    }

    #[test]
    fn prefix_upper_bound_is_above_prefix_family() {
        let upper = prefix_upper_bound("seren");
        assert!("serendipity" < upper.as_str());
        assert_eq!(upper, "seren\u{10ffff}");
    }
}
