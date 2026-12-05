//! Incremental dictionary indexing.
//!
//! A directory scan records each Markdown file in a temporary SQLite table,
//! then processes files in bounded keyset batches. Only files whose content
//! hash differs from the stored value are parsed and written; removed files
//! and their derived rows are deleted. Each batch is its own transaction, so an
//! interrupted import resumes from the last committed batch on the next run
//! instead of starting over.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::Connection;

use crate::entry::{EntryError, fold_word, parse_markdown};
use crate::store::{self, DocumentState, Store, StoreError};

/// Number of files processed per transaction. Larger batches reduce commit
/// overhead; smaller batches bound the write-ahead log and the amount of work
/// lost if a pass is interrupted.
const BATCH_SIZE: i64 = 2_000;

/// Summary of one indexing pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub entries: u64,
}

/// A dictionary validation problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LintIssue {
    pub path: String,
    pub message: String,
}

/// Summary of a full dictionary validation pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LintReport {
    pub checked: usize,
    pub issues: Vec<LintIssue>,
}

/// Indexes a directory of Markdown dictionary entries.
pub struct Indexer {
    root: PathBuf,
}

/// Errors raised while scanning, parsing, or indexing a dictionary.
#[derive(Debug)]
pub enum IndexError {
    DictionaryNotFound(PathBuf),
    EmptyDictionary(PathBuf),
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: EntryError,
    },
    Store(StoreError),
}

impl fmt::Display for IndexError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DictionaryNotFound(path) => {
                write!(
                    formatter,
                    "dictionary directory not found: {}",
                    path.display()
                )
            }
            Self::EmptyDictionary(path) => write!(
                formatter,
                "dictionary contains no Markdown files: {}; refusing to remove the existing index",
                path.display()
            ),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Parse { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::Store(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for IndexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::DictionaryNotFound(_) => None,
            Self::EmptyDictionary(_) => None,
            Self::Io { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
            Self::Store(error) => Some(error),
        }
    }
}

impl From<StoreError> for IndexError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<rusqlite::Error> for IndexError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(StoreError::from(error))
    }
}

impl Indexer {
    /// Creates an indexer for a dictionary directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Synchronizes the database with the Markdown dictionary.
    ///
    /// Every file is read and fingerprinted, but only changed content is parsed
    /// and written. Writes are committed in bounded batches so a multi-million
    /// entry import neither loads the dictionary into memory nor keeps one
    /// unbounded transaction open.
    pub fn sync(&self, store: &mut Store) -> Result<IndexReport, IndexError> {
        self.validate_root()?;

        let mut connection = store.connection_mut();
        let mut report = self.sync_connection(&mut connection)?;
        report.entries = store.stats()?.entries;
        Ok(report)
    }

    fn sync_connection(&self, connection: &mut Connection) -> Result<IndexReport, IndexError> {
        connection.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS sync_seen (
                 path      TEXT PRIMARY KEY,
                 mtime_ns  INTEGER NOT NULL,
                 size_bytes INTEGER NOT NULL
             ) WITHOUT ROWID;
             DELETE FROM sync_seen;",
        )?;

        {
            let scan = connection.unchecked_transaction()?;
            {
                let mut insert = scan.prepare(
                    "INSERT OR IGNORE INTO sync_seen (path, mtime_ns, size_bytes)
                     VALUES (?1, ?2, ?3)",
                )?;
                let root = self.root.clone();
                walk_directory(&self.root, &mut |path| {
                    let metadata = fs::metadata(path).map_err(|source| IndexError::Io {
                        path: path.to_owned(),
                        source,
                    })?;
                    let modified = metadata.modified().map_err(|source| IndexError::Io {
                        path: path.to_owned(),
                        source,
                    })?;
                    let mtime_ns = modified
                        .duration_since(UNIX_EPOCH)
                        .map(|duration| duration.as_nanos().min(i64::MAX as u128) as i64)
                        .unwrap_or(0);

                    insert.execute(rusqlite::params![
                        relative_path(&root, path),
                        mtime_ns,
                        metadata.len().min(i64::MAX as u64) as i64,
                    ])?;
                    Ok(())
                })?;
            }
            scan.commit()?;
        }

        let mut report = IndexReport::default();

        // An empty directory must not silently delete a populated index. This
        // usually means the configured dictionary path is wrong.
        let seen: i64 =
            connection.query_row("SELECT COUNT(*) FROM sync_seen", [], |row| row.get(0))?;
        if seen == 0 {
            let stored: i64 =
                connection.query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0))?;
            if stored > 0 {
                return Err(IndexError::EmptyDictionary(self.root.clone()));
            }
        }

        let mut cursor = String::new();

        loop {
            let batch = {
                let mut statement = connection.prepare(
                    "SELECT s.path, s.mtime_ns, s.size_bytes, e.content_hash
                     FROM sync_seen AS s
                     LEFT JOIN entries AS e ON e.path = s.path
                     WHERE s.path > ?1
                     ORDER BY s.path
                     LIMIT ?2",
                )?;
                statement
                    .query_map(rusqlite::params![cursor, BATCH_SIZE], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, Option<i64>>(3)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?
            };

            if batch.is_empty() {
                break;
            }
            cursor = batch.last().map(|row| row.0.clone()).unwrap_or_default();

            let transaction = connection.transaction().map_err(StoreError::from)?;
            for (relative, mtime_ns, size_bytes, previous_hash) in batch {
                let absolute = self.root.join(Path::new(&relative));
                let source =
                    fs::read_to_string(&absolute).map_err(|source| IndexError::Io {
                        path: absolute.clone(),
                        source,
                    })?;
                let state = DocumentState {
                    mtime_ns,
                    size_bytes,
                    content_hash: content_hash(source.as_bytes()) as i64,
                };

                match previous_hash {
                    Some(hash) if hash == state.content_hash => {
                        report.unchanged += 1;
                        continue;
                    }
                    Some(_) => report.updated += 1,
                    None => report.added += 1,
                }

                let entry = parse_markdown(&source).map_err(|source| IndexError::Parse {
                    path: absolute,
                    source,
                })?;

                store::upsert_document(&transaction, &relative, &entry, state)?;
            }
            transaction.commit().map_err(StoreError::from)?;
        }

        loop {
            let removed = {
                let mut statement = connection.prepare(
                    "SELECT id
                     FROM entries
                     WHERE path NOT IN (SELECT path FROM sync_seen)
                     ORDER BY id
                     LIMIT ?1",
                )?;
                statement
                    .query_map([BATCH_SIZE], |row| row.get::<_, i64>(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };

            if removed.is_empty() {
                break;
            }

            let transaction = connection.transaction().map_err(StoreError::from)?;
            for id in &removed {
                store::delete_entry(&transaction, *id)?;
            }
            transaction.commit().map_err(StoreError::from)?;
            report.removed += removed.len();
        }

        connection.execute("DELETE FROM sync_seen", [])?;
        connection.execute_batch("PRAGMA optimize;")?;
        Ok(report)
    }

    /// Validates every Markdown file without touching the database.
    pub fn lint(&self) -> Result<LintReport, IndexError> {
        self.validate_root()?;

        let mut report = LintReport::default();
        let mut words: HashMap<String, String> = HashMap::new();
        let root = self.root.clone();

        walk_directory(&self.root, &mut |path| {
            let source = fs::read_to_string(path).map_err(|source| IndexError::Io {
                path: path.to_owned(),
                source,
            })?;
            let relative = relative_path(&root, path);
            report.checked += 1;

            match parse_markdown(&source) {
                Ok(entry) => {
                    let folded = fold_word(&entry.word);
                    if let Some(existing) = words.get(&folded) {
                        report.issues.push(LintIssue {
                            path: relative,
                            message: format!(
                                "duplicate word `{}` (also in `{existing}`)",
                                entry.word
                            ),
                        });
                    } else {
                        words.insert(folded, relative);
                    }
                }
                Err(error) => report.issues.push(LintIssue {
                    path: relative,
                    message: error.to_string(),
                }),
            }

            Ok(())
        })?;

        Ok(report)
    }

    fn validate_root(&self) -> Result<(), IndexError> {
        let metadata = fs::metadata(&self.root).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                IndexError::DictionaryNotFound(self.root.clone())
            } else {
                IndexError::Io {
                    path: self.root.clone(),
                    source: error,
                }
            }
        })?;

        if !metadata.is_dir() {
            return Err(IndexError::DictionaryNotFound(self.root.clone()));
        }

        Ok(())
    }
}

fn walk_directory(
    directory: &Path,
    visitor: &mut impl FnMut(&Path) -> Result<(), IndexError>,
) -> Result<(), IndexError> {
    let mut entries = fs::read_dir(directory)
        .map_err(|source| IndexError::Io {
            path: directory.to_owned(),
            source,
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| IndexError::Io {
            path: directory.to_owned(),
            source,
        })?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|source| IndexError::Io {
            path: path.clone(),
            source,
        })?;

        if file_type.is_dir() {
            // Obsidian stores vault state under `.obsidian`, and other tools use
            // hidden folders for metadata. They are not dictionary entries.
            let hidden = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with('.'));
            if !hidden {
                walk_directory(&path, visitor)?;
            }
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        {
            visitor(&path)?;
        }
    }

    Ok(())
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Stable 64-bit FNV-1a fingerprint used only for change detection.
fn content_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
