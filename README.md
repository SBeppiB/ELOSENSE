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
- Deterministic typo correction with padded bigram/trigram candidate generation and exact Levenshtein verification.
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
cargo run --release -- organize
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
2. A `dictionary` directory in the working directory or one of its parents.
3. A `dictionary` directory near the executable, so a directly launched build
   still finds the repository dictionary.
4. The platform application-data directory, created on first launch.

The database lives at `ELOSENSE_DB` when set, otherwise
`<app-data>/elosense.db`. On Windows the app-data directory is
`%APPDATA%\com.elosense.desktop`. The Settings panel shows both resolved paths.

The interface intentionally has no file picker or Markdown editor. Editing
stays in the user's editor of choice; use **Reindex** after changing files. The
SQLite database is still disposable.

### Obsidian vault

The dictionary directory is also a valid Obsidian vault. Wiki links in
synonyms and antonyms already resolve as normal Obsidian links. To keep a large
collection browsable, `organize` moves each entry into two nested letter
folders, for example `Serendipity` becomes `dictionary/s/se/serendipity.md`:

```sh
cargo run --release -- organize
```

It leaves filenames unchanged, skips hidden folders such as `.obsidian`, and
refuses to overwrite an existing file. Reindex afterwards. To open the vault,
choose **Open folder as vault** in Obsidian and select the `dictionary` folder.
The desktop app searches nested folders recursively.

### Adding words without typing

The release executable embeds WordNet 3.0, so importing is a button, not a
terminal command. Use **Add words** in the left rail, or open **Settings → Add
words**, choose a batch size, and click **Import words**. The app writes the
Markdown entries, reindexes, and updates the counts automatically.

- Existing words are never overwritten.
- The import runs in a background worker, so the window stays responsive.
- No Python, no downloaded WordNet files, and no network are needed at runtime.
- Pressing the button again imports the next batch, most common words first.
- The single executable contains the importer and the WordNet data.

Imported entries use WordNet's definitions and examples and are a starting
point, not a substitute for editing the words you care about. To regenerate the
embedded data, see `tools/build_wordnet_bundle.py`; that build-time helper is
not required to use the app.

To import another source, convert it to the same Markdown shape first. A CSV or
JSON exporter only needs to emit one file per word with the front matter shown
below.

### One-click control panel

The app itself is the normal one-click path: **ELOSENSE** on the desktop opens
the release executable, and **Add words** in the app imports WordNet directly.

The optional **Elosense Control** shortcut adds a separate launcher for opening
the app, importing words, reindexing, opening the Obsidian vault, and opening
the dictionary folder. It is only a convenience wrapper; the executable does
not depend on it.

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
- `## Examples` is optional and may contain up to three list items.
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
| `typo` | Padded gram hashing, segment candidate generation, and Levenshtein distance. |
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

`Indexer::sync` validates the dictionary directory, then records every Markdown
file in a temporary SQLite table while streaming the directory tree. It does not
build a list of all entries or file contents in memory.

Files are processed in deterministic keyset batches of 2,000. Each batch reads
one file at a time, computes a 64-bit FNV-1a content fingerprint, and compares it
with the stored value. Only files whose fingerprint differs are parsed and
rewritten. Each batch is its own transaction, which keeps the write-ahead log
bounded and lets an interrupted import resume from the last committed batch on
the next run. Removed files are detected by an anti-join against the temporary
scan table and deleted in batches. A parse or database error rolls back the
current batch, leaving earlier committed batches intact and resumable.

Modification time and size are recorded for diagnostics but are not trusted for
change detection: a same-size edit that preserves the timestamp is still
detected by the content hash. Every unchanged file is read and hashed on each
pass, but no unchanged file is parsed or written.

The database contains:

- `entries`: validated metadata and source file state.
- `entry_terms`: normalized synonyms and antonyms, indexed by folded term.
- `typo_grams`: a contentless FTS5 index of padded bigram hashes per headword.
- `typo_trigrams`: a contentless FTS5 index of padded trigram hashes for words
  of seven or more characters, used to keep long-query typo candidate sets
  selective.
- `entry_fts`: a contentless FTS5 index over words, definitions, relations,
  examples, and sources.

Contentless FTS5 tables store only the inverted index; the display text lives
once in `entries` and `entry_terms`. The schema is versioned with
`PRAGMA user_version`. Opening a version 1 database rebuilds the derived indexes
in place and vacuums the old pages; opening a version 2 database rebuilds only
the trigram index. Neither requires users to recreate entries.

The database is disposable; deleting it and running `index` rebuilds everything.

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
- Indexing commits in bounded batches of 2,000 files rather than one giant
  transaction. Each batch is atomic; an interrupted multi-batch import resumes
  from the last committed batch on the next run. After commits, SQLite reuses
  the WAL while the app stays open and removes it on exit; the Settings panel
  reports main, WAL, and shared-memory bytes together.
- Full-text search is word-prefix based, not general substring or phrase search.
- Fuzzy matching operates on single query tokens. Candidate generation picks
  `d + 1` non-overlapping padded bigrams or trigrams, preferring rare ones from
  the gram vocabulary. Any word within `d` edits must contain at least one of
  those spaced grams. Candidates are verified with full Levenshtein distance, so
  it is not a probabilistic or lossy correction.
- The schema uses `PRAGMA user_version` and migrates version 1 and version 2
  databases in place. A database whose schema is newer than the application is
  not modified.
- The desktop app reads the dictionary path from `ELOSENSE_DICTIONARY` or the
  app-data default; it does not yet include a folder picker.

## Scalability audit notes

The million-entry upgrade kept the existing architecture and changed only what
the measurements justified:

- **Typo storage.** The old SymSpell table stored every full deletion variant in
  two redundant B-trees. At 10,000 entries it consumed 86 MiB of a 96 MiB
  database. It is replaced by contentless FTS5 bigram and trigram indexes plus
  exact Levenshtein verification. Each headword stores a linear number of grams
  instead of a quadratic number of deletion variants, and the frequency-aware
  spaced-gram selection keeps candidate sets bounded without sacrificing
  correctness.
- **Full-text storage.** `entry_fts` is now contentless, removing the duplicate
  copy of definitions, examples, relations, and sources. BM25 ranking still uses
  the full positional index.
- **Indexing memory and recovery.** Directory scanning streams into a temporary
  SQLite table, and files are parsed and written in bounded keyset batches
  instead of one unbounded pass.
- **Schema migration.** Version 1 databases rebuild their derived typo and FTS
  indexes from the existing relational rows, then vacuum reclaimed pages.
  Version 2 databases only rebuild the new trigram index.
- **Search indexes.** Relation lookup uses a composite
  `(folded, kind, entry_id)` index; exact, prefix, autocomplete, and typo lookup
  all use their appropriate index rather than scanning the dictionary.
- **No new runtime dependencies.** The library still depends only on
  `rusqlite`; the desktop shell adds Tauri and Serde in its own crate.

Remaining benchmark figures were collected with the release profile and are
machine-specific.
