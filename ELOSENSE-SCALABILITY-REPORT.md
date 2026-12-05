# ELOSENSE Scalability Upgrade — Audit and Results

This report covers the million-entry scalability work on the existing ELOSENSE
Rust + SQLite + FTS5 engine. The architecture, Markdown format, Tauri desktop
application, and user-facing behaviour are preserved. The database remains
derived data and can still be rebuilt from Markdown.

## Phase 1 — Audit

### Method

The audit used the existing release benchmark data plus a local 10,000-entry
synthetic dictionary. `dbstat` was used to attribute bytes to individual tables
and indexes. The same synthetic corpus was used before and after the change.

### Baseline: 10,000 entries, old schema

| Object | Size | Share |
| --- | ---: | ---: |
| `typo_keys` (primary B-tree) | 43.38 MiB | 45% |
| `typo_keys_lookup_idx` (second copy) | 42.41 MiB | 44% |
| `entries` | 3.27 MiB | 3% |
| `entry_fts_content` (duplicate text) | 2.80 MiB | 3% |
| `entry_fts_data` | 1.24 MiB | 1% |
| `entry_terms` + folded index | 2.23 MiB | 2% |
| Other indexes/metadata | 0.67 MiB | 1% |
| **Total database** | **96.0 MiB** | **100%** |

The old 100,000-entry run produced about 984 MiB, consistent with the same
~10 KiB per entry. The audit findings were:

1. **Typo index dominated storage.** The SymSpell table stored every full
   deletion-key string up to edit distance 2. An 18-character synthetic word
   produced about 165 keys, each stored twice: once in the
   `(entry_id, delete_key)` primary key and once in the `delete_key` lookup
   index. The two typo B-trees were 89% of the database.
2. **FTS stored duplicate content.** The default FTS5 table kept a content copy
   of word, definition, synonyms, antonyms, examples, and source in addition to
   the inverted index. `entry_fts_content` was 2.80 MiB at 10,000 entries.
3. **Redundant relation index.** `entry_terms` was indexed by `folded` only;
   relation lookup then sorted by kind and entry ID at query time.
4. **Indexing was one transaction.** A large import built an unbounded WAL and
   could lose all work if interrupted. Memory itself was bounded per file, but
   the scan loaded a vector of every file path and held one transaction open.
5. **Per-file database lookups.** State was loaded into a hash map before the
   pass, which scaled with dictionary size.
6. **Typo queries counted by scanning posting lists.** Candidate selection was
   correct but did extra work proportional to index size.

## Phase 2 — Database efficiency

- Replaced `typo_keys` with `typo_grams`, a contentless FTS5 table of padded
  bigram hashes, plus `typo_trigrams` for long queries. A word of length `n`
  stores `n + 1` bigrams (and `n + 1` trigrams only when `n >= 7`) instead of
  `O(n²)` deletion variants.
- Added `typo_gram_vocab` and `typo_trigram_vocab` (`fts5vocab`) for cheap
  document-frequency inspection.
- Made `entry_fts` contentless (`content=''`, `contentless_delete=1`). The
  display text now exists only in `entries` and `entry_terms`.
- Kept the positional FTS index (`detail=full`) because BM25 ranking needs term
  frequencies; the gram index uses `detail=none` because it only needs exact
  membership.
- Added a composite `entry_terms(folded, kind, entry_id)` index so relation
  lookup satisfies filtering and ordering in one index.
- Added `PRAGMA user_version` schema versioning, automatic v1 migration,
  incremental auto-vacuum, bounded page cache, WAL size limit, and batched
  prepared writes.
- Preserved all relational data. Nothing is discarded to save space.

## Phase 3 — Indexing efficiency

- Directory traversal now streams into a temporary SQLite table (on disk) rather
  than building a vector of every path.
- Files are processed in deterministic keyset batches of 2,000.
- Every batch is one transaction. Interrupted imports resume from the last
  committed batch because content hashes are already durable.
- Content-hash change detection is unchanged, including detection of same-size,
  same-mtime edits.
- Deletion detection uses an anti-join against the temporary scan table and
  removes entries in batches, including all derived rows.
- Per-file state lookups were replaced by a join in the batch query.
- Markdown is still parsed one file at a time; the full dictionary is never
  loaded into memory.
- Existing parse-failure and duplicate-word rollback behaviour is preserved
  within the affected batch, and tests cover both.

## Phase 4 — Search efficiency

- Exact lookup and prefix/autocomplete still use the unique `(word_folded)`
  B-tree and range scans.
- Relation lookup uses the new composite index.
- Definition search still uses FTS5 `MATCH` with BM25 and rowid tie-breaking.
- Typo correction chooses `d + 1` non-overlapping padded grams (bigrams for
  short queries, trigrams for long ones), spaced at least one gram width apart.
  A single edit can affect only one such window, so `d` edits leave at least one
  selected gram intact. Document frequencies from `fts5vocab` let the chooser
  prefer rare grams and keep the candidate set small.
- Every candidate is verified with real character Levenshtein distance. There
  is no probabilistic approximation; gram-hash collisions can add candidates
  but cannot create a false match.
- Typo candidate generation remains bounded by query length, edit distance, the
  candidate limit, and the deterministic final sort.
- A regression test compares the indexed typo results against brute-force
  Levenshtein over a dictionary containing short, long, and accented words. It
  covers the case that exposed an unsound earlier "rarest gram only" shortcut.

## Phase 5 — Benchmarks

The benchmark is reproducible with `cargo bench --bench search -- <count>`.
It uses deterministic synthetic Markdown entries with 10–14 character words,
one synonym, one antonym, three examples, and a unique numeric token. It is
synthetic data, not a real dictionary corpus.

Measurements are recorded in the final section once all scale runs finish.

## Compatibility

- Version 1 databases are migrated in place: relational entries and terms are
  kept, derived FTS/typo indexes are rebuilt from them, and the file is
  vacuumed to reclaim old pages.
- Version 2 databases are migrated in place by adding and rebuilding only the
  trigram typo index; existing full-text and bigram indexes are preserved.
- Existing Markdown dictionaries require no changes.
- The Markdown format, CLI commands, desktop commands, and search ordering are
  unchanged.
