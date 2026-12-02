# ELOSENSE

ELOSENSE is a small, fully local dictionary search engine. Every word is a
Markdown file; SQLite and its indexes are derived data that can be rebuilt at
any time.

It ships as a Rust library, a small command-line interface, and a Tauri desktop
application. There is no network access, telemetry, machine learning, or
runtime service.

For the audited implementation status, verification results, and current
benchmarks, see [ELOSENSE-Project-Brief.md](ELOSENSE-Project-Brief.md).

## Features

- Exact, case-insensitive word lookup.
- Prefix autocomplete backed by a SQLite index.
- Partial-word full-text search across definitions, synonyms, antonyms,
  examples, and sources.
- SymSpell-style typo correction and fuzzy word matching.
- Exact synonym and antonym lookup.
- Deterministic ordering and result limits.
- Incremental indexing based on a content fingerprint.
- Obsidian-compatible `[[wiki links]]` in synonyms and antonyms.
- One runtime library dependency: `rusqlite` with bundled SQLite.
- Offline desktop interface with keyboard-driven autocomplete and entry
  navigation.

## Requirements

Library and CLI:

- Stable Rust.
- A C toolchain for compiling bundled SQLite (MSVC on Windows, GCC/Clang
  elsewhere).

Desktop app, in addition:

- Node.js 20 or newer, for the TypeScript build and the Tauri CLI.
- Tauri 2 platform prerequisites. On Windows that is WebView2, which ships with
  current Windows releases; on Linux the usual WebKitGTK development packages
  are required.

## Quick start

```sh
cargo build --release

# Build or update the default database at ./elosense.db
cargo run --release -- index

cargo run --release -- search serendipity
cargo run --release -- search "fortunate discovery"
cargo run --release -- search serendipitty
cargo run --release -- suggest ser
cargo run --release -- show serendipity
cargo run --release -- stats
cargo run --release -- lint
```

Use another dictionary or database:

```sh
cargo run --release -- index --dict path/to/dictionary --db path/to/elosense.db
cargo run --release -- search ephemeral --dict path/to/dictionary --db path/to/elosense.db
```

`--limit <number>` caps search results or autocomplete suggestions. The default
is 10.

## Desktop application

The desktop app is a thin Tauri 2 shell over the same library. All search,
autocomplete, ranking, and indexing happen in Rust; the TypeScript frontend only
renders results and forwards input. It never opens SQLite itself and never
duplicates search logic.

```sh
npm install
npm run build     # compile ui/main.ts with tsc
npm run dev       # build and launch the desktop app
npm run desktop   # optimized executable via `tauri build --no-bundle`
npm run bundle    # optimized executable plus platform installers
```

`npm run desktop` is the offline-friendly production check: it produces the
executable without downloading installer tooling. `npm run bundle` may fetch
WiX or NSIS on first use; that is a build-time convenience only, not a runtime
dependency.

The app looks for the dictionary in this order:

1. `ELOSENSE_DICTIONARY`, if set.
2. `./dictionary`, when run from the repository.
3. The platform application-data directory, created on first launch.

The database lives at `ELOSENSE_DB` when set, otherwise
`<app-data>/elosense.db`. On Windows the app-data directory is
`%APPDATA%\com.elosense.desktop`. The Settings panel shows both resolved paths.

The interface intentionally has no file picker or Markdown editor. Editing
stays in the user's editor of choice; use **Reindex** after changing files. The
SQLite database is still disposable.

Keyboard controls:

| Key | Action |
| --- | --- |
| `/` or `Ctrl/Cmd+K` | Focus the search field |
| `↑` / `↓` | Move through autocomplete suggestions |
| `Enter` | Search, or open the highlighted suggestion |
| `Esc` | Dismiss suggestions or the settings panel |

The desktop app opens a second SQLite connection for queries. That connection is
not opened in SQLite read-only mode; it is a separate read-write connection used
only for query and status commands. While a reindex pass holds the write
transaction, searches continue against the last committed snapshot instead of
blocking the window.

## Dictionary format

Each `.md` file is one entry. The filename is only an identifier; the `word`
front matter field is authoritative.

```markdown
---
word: Serendipity
part_of_speech: noun
elegance: 4
formality: 3
rarity: 4
---

# Serendipity

## Definition

The occurrence of a fortunate discovery by chance.

## Synonyms

- [[Fortuity]]
- [[Chance|chance]]
- [[Luck#Noun|luck]]

## Antonyms

- [[Misfortune]]

## Examples

1. Finding the rare book was pure serendipity.
2. The collaboration began through a happy act of serendipity.
3. She allowed room for serendipity in her plans.

## Source

*The Three Princes of Serendip* — Horace Walpole, 1754
```

Rules:

- Required front matter: `word`, `part_of_speech`, `elegance`, `formality`,
  and `rarity`.
- The three levels are integers from 1 to 5.
- `## Definition` is required and must not be empty.
- `## Examples` is required and must contain exactly three list items.
- `## Synonyms`, `## Antonyms`, and `## Source` are optional.
- Words must be unique ignoring case. `lint` and `index` report duplicates.
- Wiki-link aliases and headings (`[[target|alias]]`, `[[target#heading]]`)
  are reduced to the target.

After editing Markdown, run `index`; every file is fingerprinted, but only
changed files are parsed and rewritten.

## Search behaviour

Results are assembled in this deterministic priority order:

1. Exact word match.
2. Exact synonym or antonym match.
3. Word prefix match.
4. Fuzzy word match, only as a fallback when there is no exact, relation, or
   prefix match.
5. Full-text match.

Each entry appears once, under the strongest matching rule. Full-text matching
treats every query token as a prefix, which provides partial-word search without
exposing FTS syntax to the user. Fuzzy matching is limited to single tokens and
uses edit distance 1 below five characters and edit distance 2 otherwise.

Matches within a group are sorted by distance, word, or SQLite FTS rank as
appropriate, with database IDs as final tie-breakers. Search never depends on
system locale, randomness, network state, or external services.

## Architecture

| Module | Responsibility |
| --- | --- |
| `entry` | Parse and validate Markdown entries. No database code. |
| `typo` | Deletion-key generation and Levenshtein distance. |
| `store` | SQLite schema, incremental writes, reads, and counts. |
| `index` | Directory scanning, incremental synchronization, and linting. |
| `search` | Deterministic search and autocomplete orchestration. |
| `main` | Thin CLI over the library. |
| `src-tauri` | Tauri commands and window configuration. |
| `ui` | TypeScript, HTML, and CSS interface. No search logic. |

The Markdown parser has no dependency on storage. The storage layer has no
dependency on the CLI or desktop app. Both frontends use the same public
`Store`, `Indexer`, and `SearchEngine` API.

### Indexing

`Indexer::sync` scans the dictionary, reads each Markdown file, and computes a
64-bit FNV-1a content fingerprint. Only files whose fingerprint differs from
the stored value are parsed and rewritten. Modification time and size are
recorded when a file is parsed for diagnostics, but they are not trusted for
change detection: a same-size edit that preserves the timestamp is still
detected. All writes for
one scan occur in a single transaction. Removed files have their entry,
relations, typo keys, and full-text row deleted. A parse or database error rolls
back the entire pass, leaving the previous index intact.

The trade-off is deliberate: every unchanged file is read on each pass, but no
unchanged file is parsed or written. Hashing is fast compared with Markdown
parsing and keeps change detection correct without a platform-specific
filesystem watcher.

The database contains:

- `entries`: validated metadata and source file state.
- `entry_terms`: normalized synonyms and antonyms, indexed by folded term.
- `typo_keys`: SymSpell deletion variants for each word.
- `entry_fts`: an FTS5 index over words, definitions, relations, examples, and
  sources.

The schema is created automatically. The database is disposable; deleting it
and running `index` rebuilds everything.

## Development

```sh
cargo test
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo bench --bench search            # 5,000 entries
cargo bench --bench search -- 100000  # arbitrary count
```

The benchmark builds a temporary synthetic dictionary at the requested size,
indexes it into a file-backed database, then measures search operations. It
does not use an external benchmark framework. Reindexing is measured after the
initial pass, so it exercises the unchanged-content path.

Frontend type-checking and the production desktop build:

```sh
npm install
npm run build
npm run desktop   # optimized executable, no installer tooling
npm run bundle    # optimized executable plus installers
```

Desktop Rust code can be checked without launching a window:

```sh
cargo check --manifest-path src-tauri/Cargo.toml
```

Benchmark on 2026-12-01, Windows, Intel Core i5-13400F, 16 GB RAM, Rust 1.96.1,
release profile. The benchmark is intentionally end-to-end: it builds a
temporary Markdown dictionary, indexes it into a file-backed WAL database, then
times queries against that database. Database size is measured after the
connection closes and the WAL has been checkpointed.

| Scale | Full index | Unchanged reindex | Exact | Prefix | Definition | Autocomplete | Synonym | Typo | Peak RSS | Database |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 5,000 | 11.60 s | 734 ms | 199 µs | 296 µs | 2.97 ms | 24.6 µs | 165 µs | 974 µs | 11.8 MB | 47.6 MiB |
| 10,000 | 27.15 s | 1.14 s | 136 µs | 203 µs | 4.90 ms | 12.9 µs | 189 µs | 1.16 ms | 13.5 MB | 96.0 MiB |
| 100,000 | 468.7 s | 29.2 s | 405 µs | 285 µs | 55.5 ms | 16.2 µs | 310 µs | 1.25 ms | 74.5 MB | 984 MiB |

Observations:

- Indexing is roughly linear in entries, at about 2.3–2.7 ms per entry up to
  10,000 and 4.7 ms per entry at 100,000. The growth comes from larger B-tree
  and FTS indexes and a larger write-ahead log, not from loading the dictionary
  into memory. Peak RSS stayed below 75 MB at 100,000 entries.
- Database growth is about 10 KiB per entry. Typo keys and the FTS index
  dominate; the Markdown source is roughly 25 times smaller.
- The unchanged reindex is dominated by opening, reading, and hashing every
  file. At 100,000 entries it is 29 s, or about 292 µs per file.
- The definition benchmark uses a three-token query that includes two very common
  words plus a numeric prefix. It is a broader FTS ranking measurement than a
  typical single-definition lookup, not a claim that the numeric token alone
  matches thousands of entries.
- A 500,000-entry run was not attempted on this machine. Extrapolating the
  measured storage cost puts it near 5 GiB of database plus a similar WAL peak,
  and the 100,000-entry pass already takes almost eight minutes. The figures
  above are reported rather than extrapolated silently.

These figures are machine-specific. Re-run the benchmark on the target machine
before making performance claims.

## Current limits

- Change detection hashes file contents with 64-bit FNV-1a. A deliberate
  64-bit collision combined with an identical file size would be missed, but
  no accidental collision is plausible for a dictionary of this size.
- Every unchanged file is read and hashed on each pass. This is the cost of
  correct change detection without a filesystem watcher.
- An initial index runs in one write transaction. On very large dictionaries
  this produces a large WAL file and holds a long-lived write lock, but it
  keeps the index atomic. After the commit, SQLite reuses the WAL while the app
  stays open and removes it on exit; the Settings panel reports main, WAL, and
  shared-memory bytes together.
- Full-text search is word-prefix based, not general substring or phrase search.
- Fuzzy matching operates on single query tokens.
- There is no schema migration framework. Delete and rebuild the database after
  an incompatible schema change.
- The desktop app reads the dictionary path from `ELOSENSE_DICTIONARY` or the
  app-data default; it does not yet include a folder picker.

## Audit notes

This version was reviewed for correctness and measured performance before the
desktop interface was added. The changes were deliberately small:

- **Change detection.** Modification time plus size was replaced with a
  content fingerprint, closing a real missed-edit case. A regression test
  rewrites a file with the same size, restores its original timestamp, and
  verifies that the entry still updates.
- **Search gating.** Prefix, fuzzy, and full-text stages now stop once the
  requested result count is full. Fuzzy matching remains a fallback only when
  no exact, relation, or prefix match exists. Result order is unchanged.
- **Failure recovery.** Tests now cover parse failures, duplicate-word
  failures, and file deletion, verifying that a failed pass leaves the previous
  index and every derived table intact.
- **Storage compatibility.** Opening an older database adds the
  `content_hash` column in place; the first pass then reindexes all entries
  once. Rebuilding from Markdown remains the supported recovery path.
- **No new runtime dependencies.** The library still depends only on
  `rusqlite`; the desktop shell adds Tauri and Serde in its own crate.

Remaining benchmark figures were collected with the release profile and are
machine-specific.
