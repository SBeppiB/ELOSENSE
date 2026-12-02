//! Incremental dictionary indexing.
//!
//! A directory scan reads and hashes each Markdown file. Only files whose
//! content hash differs from the stored value are parsed and written; removed
//! files and their derived rows are deleted. All writes for a scan happen in
//! one transaction.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::entry::{EntryError, fold_word, parse_markdown};
use crate::store::{self, DocumentState, Store, StoreError};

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

impl Indexer {
    /// Creates an indexer for a dictionary directory.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Synchronizes the database with the Markdown dictionary.
    ///
    /// Every file is read and fingerprinted, but only changed content is parsed
    /// and written. A parse or database failure rolls back the whole pass,
    /// leaving the previous index intact.
    pub fn sync(&self, store: &mut Store) -> Result<IndexReport, IndexError> {
        let documents = self.scan()?;
        let indexed = store::document_states(store.connection())?;
        let current_paths = documents
            .iter()
            .map(|document| document.relative_path.as_str())
            .collect::<HashSet<_>>();
        let removed_paths = indexed
            .keys()
            .filter(|path| !current_paths.contains(path.as_str()))
            .cloned()
            .collect::<Vec<_>>();

        let mut report = IndexReport {
            removed: removed_paths.len(),
            ..IndexReport::default()
        };

        let transaction = store
            .connection_mut()
            .transaction()
            .map_err(StoreError::from)?;

        for path in &removed_paths {
            store::delete_document(&transaction, path)?;
        }

        for document in documents {
            let source =
                fs::read_to_string(&document.absolute_path).map_err(|source| IndexError::Io {
                    path: document.absolute_path.clone(),
                    source,
                })?;
            let state = DocumentState {
                mtime_ns: document.mtime_ns,
                size_bytes: document.size_bytes,
                content_hash: content_hash(source.as_bytes()) as i64,
            };

            if let Some(previous) = indexed.get(&document.relative_path) {
                if previous.content_hash == state.content_hash {
                    report.unchanged += 1;
                    continue;
                }
                report.updated += 1;
            } else {
                report.added += 1;
            }

            let entry = parse_markdown(&source).map_err(|source| IndexError::Parse {
                path: document.absolute_path.clone(),
                source,
            })?;

            store::upsert_document(&transaction, &document.relative_path, &entry, state)?;
        }

        transaction.commit().map_err(StoreError::from)?;
        report.entries = store.stats()?.entries;
        Ok(report)
    }

    /// Validates every Markdown file without touching the database.
    pub fn lint(&self) -> Result<LintReport, IndexError> {
        let documents = self.scan()?;
        let mut report = LintReport {
            checked: documents.len(),
            ..LintReport::default()
        };
        let mut words: HashMap<String, String> = HashMap::new();

        for document in documents {
            let source =
                fs::read_to_string(&document.absolute_path).map_err(|source| IndexError::Io {
                    path: document.absolute_path.clone(),
                    source,
                })?;

            match parse_markdown(&source) {
                Ok(entry) => {
                    let folded = fold_word(&entry.word);
                    if let Some(existing) = words.get(&folded) {
                        report.issues.push(LintIssue {
                            path: document.relative_path,
                            message: format!(
                                "duplicate word `{}` (also in `{existing}`)",
                                entry.word
                            ),
                        });
                    } else {
                        words.insert(folded, document.relative_path);
                    }
                }
                Err(error) => report.issues.push(LintIssue {
                    path: document.relative_path,
                    message: error.to_string(),
                }),
            }
        }

        Ok(report)
    }

    fn scan(&self) -> Result<Vec<ScannedDocument>, IndexError> {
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

        let mut files = Vec::new();
        walk_directory(&self.root, &mut files)?;
        files.sort();

        files
            .into_iter()
            .map(|path| {
                let metadata = fs::metadata(&path).map_err(|source| IndexError::Io {
                    path: path.clone(),
                    source,
                })?;
                let modified = metadata.modified().map_err(|source| IndexError::Io {
                    path: path.clone(),
                    source,
                })?;
                let mtime_ns = modified
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_nanos().min(i64::MAX as u128) as i64)
                    .unwrap_or(0);

                Ok(ScannedDocument {
                    relative_path: relative_path(&self.root, &path),
                    absolute_path: path,
                    mtime_ns,
                    size_bytes: metadata.len().min(i64::MAX as u64) as i64,
                })
            })
            .collect()
    }
}

fn walk_directory(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), IndexError> {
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
            walk_directory(&path, files)?;
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        {
            files.push(path);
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

struct ScannedDocument {
    relative_path: String,
    absolute_path: PathBuf,
    mtime_ns: i64,
    size_bytes: i64,
}
