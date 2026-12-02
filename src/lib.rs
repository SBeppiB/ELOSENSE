//! ELOSENSE is a local, deterministic dictionary search engine.
//!
//! Markdown files are the source of truth. [`Indexer`] parses them and fills a
//! SQLite database; [`SearchEngine`] provides exact, prefix, full-text, relation,
//! and fuzzy search over the derived index.
//!
//! The library has no UI dependency. The `elosense` binary is one possible
//! front end.

pub mod entry;
pub mod index;
pub mod search;
pub mod store;

mod typo;

pub use entry::{Entry, EntryError};
pub use index::{IndexError, IndexReport, Indexer, LintIssue, LintReport};
pub use search::{Correction, MatchKind, SearchEngine, SearchHit, SearchResponse};
pub use store::{Store, StoreError, StoreStats};
