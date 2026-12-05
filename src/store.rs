//! SQLite storage and schema management.
//!
//! The database is entirely derived data. It can be deleted at any time and
//! rebuilt from the Markdown dictionary without loss.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

use crate::entry::{Entry, fold_word};
use crate::typo::{bigram_keys, trigram_keys};

const SCHEMA_VERSION: i64 = 3;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS entries (
    id              INTEGER PRIMARY KEY,
    path            TEXT NOT NULL UNIQUE,
    word            TEXT NOT NULL,
    word_folded     TEXT NOT NULL UNIQUE,
    part_of_speech  TEXT NOT NULL,
    elegance        INTEGER NOT NULL CHECK (elegance BETWEEN 1 AND 5),
    formality       INTEGER NOT NULL CHECK (formality BETWEEN 1 AND 5),
    rarity          INTEGER NOT NULL CHECK (rarity BETWEEN 1 AND 5),
    definition      TEXT NOT NULL,
    source          TEXT,
    examples        TEXT NOT NULL,
    mtime_ns        INTEGER NOT NULL,
    size_bytes      INTEGER NOT NULL,
    content_hash    INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS entry_terms (
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    kind     TEXT NOT NULL CHECK (kind IN ('synonym', 'antonym')),
    term     TEXT NOT NULL,
    folded   TEXT NOT NULL,
    PRIMARY KEY (entry_id, kind, term)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS entry_terms_folded_idx
    ON entry_terms(folded, kind, entry_id);

-- Contentless FTS5 tables store only the inverted index, not a duplicate copy
-- of the source text. The relational tables remain the display source.
CREATE VIRTUAL TABLE IF NOT EXISTS entry_fts USING fts5(
    word,
    definition,
    synonyms,
    antonyms,
    examples,
    source,
    tokenize = 'unicode61 remove_diacritics 2',
    content = '',
    contentless_delete = 1
);

-- Padded bigram hashes used to generate a bounded typo candidate set.
-- detail=none is sufficient because only exact gram membership is queried.
CREATE VIRTUAL TABLE IF NOT EXISTS typo_grams USING fts5(
    grams,
    tokenize = 'ascii',
    content = '',
    contentless_delete = 1,
    detail = none
);

-- Read-only vocabulary over `typo_grams`; gives document frequencies without
-- scanning posting lists, so unlike-gram pruning stays cheap at any scale.
CREATE VIRTUAL TABLE IF NOT EXISTS typo_gram_vocab USING fts5vocab(typo_grams, 'row');

CREATE VIRTUAL TABLE IF NOT EXISTS typo_trigrams USING fts5(
    grams,
    tokenize = 'ascii',
    content = '',
    contentless_delete = 1,
    detail = none
);

CREATE VIRTUAL TABLE IF NOT EXISTS typo_trigram_vocab
    USING fts5vocab(typo_trigrams, 'row');
"#;

/// Counts for the `stats` command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoreStats {
    pub entries: u64,
    pub synonyms: u64,
    pub antonyms: u64,
}

/// Metadata and content fingerprint used to decide whether a Markdown file
/// needs reindexing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DocumentState {
    pub mtime_ns: i64,
    pub size_bytes: i64,
    pub content_hash: i64,
}

/// An owned SQLite connection.
pub struct Store {
    connection: Connection,
}

/// Errors raised by the storage layer.
#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    DuplicateWord {
        word: String,
        path: String,
        existing_path: String,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "database error: {error}"),
            Self::Io(error) => write!(formatter, "file error: {error}"),
            Self::DuplicateWord {
                word,
                path,
                existing_path,
            } => write!(
                formatter,
                "word `{word}` appears in both `{path}` and `{existing_path}`"
            ),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            Self::Io(error) => Some(error),
            Self::DuplicateWord { .. } => None,
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl Store {
    /// Opens a database file, creating it and its parent directory if needed.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        Self::initialize(Connection::open(path)?)
    }

    /// Opens an in-memory database. Useful for tests and benchmarks.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::initialize(Connection::open_in_memory()?)
    }

    fn initialize(connection: Connection) -> Result<Self, StoreError> {
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA page_size = 8192;
             PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA temp_store = FILE;
             PRAGMA cache_size = -32768;
             PRAGMA journal_size_limit = 67108864;
             PRAGMA mmap_size = 268435456;",
        )?;
        initialize_schema(&connection)?;
        Ok(Self { connection })
    }

    /// Returns dictionary and relation counts.
    pub fn stats(&self) -> Result<StoreStats, StoreError> {
        let entries = count(&self.connection, "entries")?;
        let synonyms = count_terms(&self.connection, "synonym")?;
        let antonyms = count_terms(&self.connection, "antonym")?;

        Ok(StoreStats {
            entries,
            synonyms,
            antonyms,
        })
    }

    /// Returns every indexed word in folded form. Used by importers to avoid
    /// overwriting entries the user already has.
    pub fn word_set(&self) -> Result<HashSet<String>, StoreError> {
        let mut statement = self.connection.prepare("SELECT word_folded FROM entries")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut words = HashSet::new();
        for row in rows {
            words.insert(row?);
        }
        Ok(words)
    }

    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
}

fn initialize_schema(connection: &Connection) -> Result<(), StoreError> {
    let has_entries: bool = connection.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'entries'
         )",
        [],
        |row| row.get(0),
    )?;

    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;

    if !has_entries {
        connection.execute_batch(SCHEMA)?;
        connection.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        return Ok(());
    }

    ensure_content_hash_column(connection)?;

    if version >= SCHEMA_VERSION {
        connection.execute_batch(SCHEMA)?;
        return Ok(());
    }

    // Schema v1 stored every SymSpell deletion key in two redundant B-trees
    // and duplicated all searchable text in the FTS content table. The
    // relational `entries` and `entry_terms` rows are authoritative, so the
    // derived typo and full-text indexes can be rebuilt in place without
    // asking users to export or recreate their dictionary.
    //
    // Schema v2 had bigram typo candidates only. Schema v3 adds the trigram
    // index used for longer queries; a v2 database only needs that index
    // rebuilt, so its existing full-text and bigram indexes are preserved.
    let transaction = connection.unchecked_transaction()?;
    let needs_vacuum = if version < 2 {
        transaction.execute_batch(
            "DROP TABLE IF EXISTS typo_trigram_vocab;
             DROP TABLE IF EXISTS typo_gram_vocab;
             DROP TABLE IF EXISTS typo_trigrams;
             DROP TABLE IF EXISTS typo_keys;
             DROP TABLE IF EXISTS entry_fts;
             DROP INDEX IF EXISTS entry_terms_folded_idx;",
        )?;
        transaction.execute_batch(SCHEMA)?;
        rebuild_derived(&transaction)?;
        true
    } else {
        transaction.execute_batch(
            "DROP TABLE IF EXISTS typo_trigram_vocab;
             DROP TABLE IF EXISTS typo_trigrams;",
        )?;
        transaction.execute_batch(SCHEMA)?;
        rebuild_typo_trigrams(&transaction)?;
        false
    };
    transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    transaction.commit()?;
    // Dropping the old typo/FTS tables leaves their pages on SQLite's free
    // list. VACUUM returns them to the filesystem so an upgraded database
    // immediately reflects the smaller schema instead of keeping the old file
    // size indefinitely.
    if needs_vacuum {
        connection.execute_batch("VACUUM; PRAGMA optimize;")?;
    }
    Ok(())
}

fn ensure_content_hash_column(connection: &Connection) -> Result<(), StoreError> {
    let mut statement = connection.prepare("PRAGMA table_info(entries)")?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;

    if !columns.iter().any(|column| column == "content_hash") {
        connection.execute(
            "ALTER TABLE entries ADD COLUMN content_hash INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

/// Rebuilds every derived index from `entries` and `entry_terms`.
///
/// Used by the in-place schema migration. Entries are read in keyset batches so
/// the migration's memory use stays bounded regardless of dictionary size.
fn rebuild_derived(connection: &Connection) -> Result<(), StoreError> {
    connection.execute("DELETE FROM entry_fts", [])?;
    connection.execute("DELETE FROM typo_grams", [])?;
    connection.execute("DELETE FROM typo_trigrams", [])?;

    for_each_stored_entry(connection, |id, entry| {
        insert_full_text(connection, id, entry)?;
        let folded = fold_word(&entry.word);
        insert_typo_grams(connection, id, &folded)
    })
}

/// Rebuilds only the trigram typo index, preserving the full-text and bigram
/// indexes. Used by the v2 to v3 migration.
fn rebuild_typo_trigrams(connection: &Connection) -> Result<(), StoreError> {
    connection.execute("DELETE FROM typo_trigrams", [])?;

    for_each_stored_entry(connection, |id, entry| {
        insert_typo_trigrams(connection, id, &fold_word(&entry.word))
    })
}

/// Calls `visit` for every stored entry in bounded keyset batches.
fn for_each_stored_entry(
    connection: &Connection,
    mut visit: impl FnMut(i64, &Entry) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let mut last_id = 0i64;
    loop {
        let ids = {
            let mut statement = connection
                .prepare("SELECT id FROM entries WHERE id > ?1 ORDER BY id LIMIT 512")?;
            statement
                .query_map([last_id], |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };

        if ids.is_empty() {
            break;
        }

        for id in ids {
            if let Some(entry) = load_entry(connection, id)? {
                visit(id, &entry)?;
                last_id = id;
            }
        }
    }

    Ok(())
}

fn count(connection: &Connection, table: &str) -> Result<u64, StoreError> {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    let value: i64 = connection.query_row(&sql, [], |row| row.get(0))?;
    Ok(value as u64)
}

fn count_terms(connection: &Connection, kind: &str) -> Result<u64, StoreError> {
    let value: i64 = connection.query_row(
        "SELECT COUNT(*) FROM entry_terms WHERE kind = ?1",
        [kind],
        |row| row.get(0),
    )?;
    Ok(value as u64)
}

/// Loads one entry by database ID.
pub(crate) fn load_entry(connection: &Connection, id: i64) -> Result<Option<Entry>, StoreError> {
    let entry = connection
        .query_row(
            "SELECT word, part_of_speech, elegance, formality, rarity,
                    definition, source, examples
             FROM entries
             WHERE id = ?1",
            [id],
            |row| {
                let examples: String = row.get(7)?;
                Ok(Entry {
                    word: row.get(0)?,
                    part_of_speech: row.get(1)?,
                    elegance: row.get(2)?,
                    formality: row.get(3)?,
                    rarity: row.get(4)?,
                    definition: row.get(5)?,
                    synonyms: Vec::new(),
                    antonyms: Vec::new(),
                    examples: examples.lines().map(str::to_owned).collect::<Vec<String>>(),
                    source: row.get(6)?,
                })
            },
        )
        .optional()?;

    let Some(mut entry) = entry else {
        return Ok(None);
    };

    let mut statement = connection.prepare_cached(
        "SELECT kind, term
         FROM entry_terms
         WHERE entry_id = ?1
         ORDER BY kind, term",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;

    for row in rows {
        let (kind, term) = row?;
        if kind == "synonym" {
            entry.synonyms.push(term);
        } else {
            entry.antonyms.push(term);
        }
    }

    Ok(Some(entry))
}

pub(crate) fn find_id_by_word(
    connection: &Connection,
    folded_word: &str,
) -> Result<Option<i64>, StoreError> {
    Ok(connection
        .query_row(
            "SELECT id FROM entries WHERE word_folded = ?1",
            [folded_word],
            |row| row.get(0),
        )
        .optional()?)
}

/// Inserts or replaces one document inside the caller's transaction.
pub(crate) fn upsert_document(
    connection: &Connection,
    path: &str,
    entry: &Entry,
    state: DocumentState,
) -> Result<(), StoreError> {
    let folded = fold_word(&entry.word);

    let conflict: Option<String> = connection
        .query_row(
            "SELECT path FROM entries WHERE word_folded = ?1 AND path <> ?2",
            params![folded, path],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(existing_path) = conflict {
        // A dictionary may be reorganized between runs. If the old location is
        // no longer part of this scan, treat the conflict as a move and replace
        // the stale row instead of rejecting the whole index.
        let still_present: bool = connection
            .query_row(
                "SELECT 1 FROM sync_seen WHERE path = ?1",
                [&existing_path],
                |_| Ok(()),
            )
            .optional()?
            .is_some();

        if still_present {
            return Err(StoreError::DuplicateWord {
                word: entry.word.clone(),
                path: path.to_owned(),
                existing_path,
            });
        }

        let stale_id: i64 = connection.query_row(
            "SELECT id FROM entries WHERE path = ?1",
            [&existing_path],
            |row| row.get(0),
        )?;
        delete_entry(connection, stale_id)?;
    }

    let previous_id: Option<i64> = connection
        .query_row("SELECT id FROM entries WHERE path = ?1", [path], |row| {
            row.get(0)
        })
        .optional()?;

    if let Some(id) = previous_id {
        delete_entry(connection, id)?;
    }

    connection.execute(
        "INSERT INTO entries (
             path, word, word_folded, part_of_speech,
             elegance, formality, rarity, definition, source,
             examples, mtime_ns, size_bytes, content_hash
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            path,
            entry.word,
            folded,
            entry.part_of_speech,
            entry.elegance,
            entry.formality,
            entry.rarity,
            entry.definition,
            entry.source,
            entry.examples.join("\n"),
            state.mtime_ns,
            state.size_bytes,
            state.content_hash,
        ],
    )?;

    let id = connection.last_insert_rowid();
    insert_terms(connection, id, "synonym", &entry.synonyms)?;
    insert_terms(connection, id, "antonym", &entry.antonyms)?;
    insert_full_text(connection, id, entry)?;
    insert_typo_grams(connection, id, &folded)?;

    Ok(())
}

fn insert_terms(
    connection: &Connection,
    id: i64,
    kind: &str,
    terms: &[String],
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "INSERT OR IGNORE INTO entry_terms (entry_id, kind, term, folded)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for term in terms {
        statement.execute(params![id, kind, term, fold_word(term)])?;
    }
    Ok(())
}

fn insert_full_text(connection: &Connection, id: i64, entry: &Entry) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO entry_fts
             (rowid, word, definition, synonyms, antonyms, examples, source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            entry.word,
            entry.definition,
            entry.synonyms.join(", "),
            entry.antonyms.join(", "),
            entry.examples.join("\n"),
            entry.source.as_deref().unwrap_or(""),
        ],
    )?;
    Ok(())
}

fn insert_typo_grams(
    connection: &Connection,
    id: i64,
    folded_word: &str,
) -> Result<(), StoreError> {
    let grams = bigram_keys(folded_word);
    if !grams.is_empty() {
        connection.execute(
            "INSERT INTO typo_grams (rowid, grams) VALUES (?1, ?2)",
            params![id, grams.join(" ")],
        )?;
    }

    insert_typo_trigrams(connection, id, folded_word)?;
    Ok(())
}

fn insert_typo_trigrams(
    connection: &Connection,
    id: i64,
    folded_word: &str,
) -> Result<(), StoreError> {
    // A trigram query is used for words of nine or more characters with up to
    // two edits, so a real match can be as short as seven characters. Index
    // trigrams from that minimum length.
    if folded_word.chars().count() >= 7 {
        let trigrams = trigram_keys(folded_word);
        if !trigrams.is_empty() {
            connection.execute(
                "INSERT INTO typo_trigrams (rowid, grams) VALUES (?1, ?2)",
                params![id, trigrams.join(" ")],
            )?;
        }
    }
    Ok(())
}

/// Deletes an entry by ID, including its full-text and typo-index rows.
pub(crate) fn delete_entry(connection: &Connection, id: i64) -> Result<(), StoreError> {
    connection.execute("DELETE FROM entry_fts WHERE rowid = ?1", [id])?;
    connection.execute("DELETE FROM typo_grams WHERE rowid = ?1", [id])?;
    connection.execute("DELETE FROM typo_trigrams WHERE rowid = ?1", [id])?;
    connection.execute("DELETE FROM entries WHERE id = ?1", [id])?;
    Ok(())
}
