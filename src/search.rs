//! Deterministic dictionary search.
//!
//! Results are assembled in priority order: exact word, exact synonym or
//! antonym, word prefix, fuzzy word, then full-text. Each entry appears at most
//! once, under the strongest matching rule.

use std::collections::HashSet;
use std::fmt;

use rusqlite::{params, params_from_iter, types::Value};

use crate::entry::{Entry, fold_word};
use crate::store::{self, Store, StoreError};
use crate::typo::{deletion_keys, levenshtein, max_edit_distance};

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
        let mut statement = self.store.connection().prepare_cached(
            "SELECT DISTINCT entry_id, kind
             FROM entry_terms
             WHERE folded = ?1
             ORDER BY CASE kind WHEN 'synonym' THEN 0 ELSE 1 END, entry_id
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![folded, (limit * 2) as i64], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;

        for row in rows {
            let (id, kind) = row?;
            let kind = if kind == "synonym" {
                MatchKind::Synonym
            } else {
                MatchKind::Antonym
            };
            push_entry(self.store.connection(), id, kind, seen, hits, limit)?;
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
        let keys = deletion_keys(folded, distance_limit);
        let placeholders = std::iter::repeat_n("?", keys.len())
            .collect::<Vec<_>>()
            .join(", ");

        let sql = format!(
            "SELECT DISTINCT e.id, e.word, e.word_folded
             FROM typo_keys AS keys
             JOIN entries AS e ON e.id = keys.entry_id
             WHERE keys.delete_key IN ({placeholders})
               AND length(e.word_folded) BETWEEN ? AND ?
             ORDER BY e.word_folded, e.id
             LIMIT {MAX_TYPO_CANDIDATES}"
        );

        let mut parameters = keys.into_iter().map(Value::Text).collect::<Vec<_>>();
        parameters.push(Value::Integer(
            query_length.saturating_sub(distance_limit) as i64
        ));
        parameters.push(Value::Integer((query_length + distance_limit) as i64));

        let mut statement = self.store.connection().prepare(&sql)?;
        let rows = statement.query_map(params_from_iter(parameters.iter()), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;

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
