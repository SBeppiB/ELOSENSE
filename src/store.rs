//! SQLite storage and schema management.
//!
//! The database is entirely derived data. It can be deleted at any time and
//! rebuilt from the Markdown dictionary without loss.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};

use crate::entry::{Entry, fold_word};
use crate::typo::{MAX_EDIT_DISTANCE, deletion_keys};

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
    ON entry_terms(folded);

CREATE TABLE IF NOT EXISTS typo_keys (
    entry_id   INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    delete_key TEXT NOT NULL,
    PRIMARY KEY (entry_id, delete_key)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS typo_keys_lookup_idx
    ON typo_keys(delete_key);

CREATE VIRTUAL TABLE IF NOT EXISTS entry_fts USING fts5(
    word,
    definition,
    synonyms,
    antonyms,
    examples,
    source,
    tokenize = 'unicode61 remove_diacritics 2'
);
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
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        connection.execute_batch(SCHEMA)?;
        ensure_content_hash_column(&connection)?;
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

    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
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

pub(crate) fn document_states(
    connection: &Connection,
) -> Result<HashMap<String, DocumentState>, StoreError> {
    let mut statement =
        connection.prepare("SELECT path, mtime_ns, size_bytes, content_hash FROM entries")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            DocumentState {
                mtime_ns: row.get(1)?,
                size_bytes: row.get(2)?,
                content_hash: row.get(3)?,
            },
        ))
    })?;

    let mut states = HashMap::new();
    for row in rows {
        let (path, state) = row?;
        states.insert(path, state);
    }
    Ok(states)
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
        return Err(StoreError::DuplicateWord {
            word: entry.word.clone(),
            path: path.to_owned(),
            existing_path,
        });
    }

    let previous_id: Option<i64> = connection
        .query_row("SELECT id FROM entries WHERE path = ?1", [path], |row| {
            row.get(0)
        })
        .optional()?;

    if let Some(id) = previous_id {
        connection.execute("DELETE FROM entry_fts WHERE rowid = ?1", [id])?;
        connection.execute("DELETE FROM entries WHERE id = ?1", [id])?;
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
    insert_typo_keys(connection, id, &folded)?;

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

fn insert_typo_keys(connection: &Connection, id: i64, folded_word: &str) -> Result<(), StoreError> {
    let mut statement = connection
        .prepare_cached("INSERT OR IGNORE INTO typo_keys (entry_id, delete_key) VALUES (?1, ?2)")?;
    for key in deletion_keys(folded_word, MAX_EDIT_DISTANCE) {
        statement.execute(params![id, key])?;
    }
    Ok(())
}

/// Deletes a document and all of its derived rows.
pub(crate) fn delete_document(connection: &Connection, path: &str) -> Result<bool, StoreError> {
    let id: Option<i64> = connection
        .query_row("SELECT id FROM entries WHERE path = ?1", [path], |row| {
            row.get(0)
        })
        .optional()?;

    let Some(id) = id else {
        return Ok(false);
    };

    connection.execute("DELETE FROM entry_fts WHERE rowid = ?1", [id])?;
    connection.execute("DELETE FROM entries WHERE id = ?1", [id])?;
    Ok(true)
}
