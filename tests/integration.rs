use std::fs;
use std::fs::{FileTimes, OpenOptions};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use elosense::{Correction, IndexError, Indexer, MatchKind, SearchEngine, Store, StoreError};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

fn temporary_dictionary(label: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!(
        "elosense-test-{}-{}-{label}",
        process::id(),
        NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn document(word: &str, definition: &str, synonym: &str) -> String {
    format!(
        r#"---
word: {word}
part_of_speech: noun
elegance: 3
formality: 3
rarity: 3
---

## Definition

{definition}

## Synonyms

- [[{synonym}]]

## Antonyms

- [[Opposite]]

## Examples

1. First example for {word}.
2. Second example for {word}.
3. Third example for {word}.
"#
    )
}

fn rich_document(word: &str, definition: &str, synonyms: &[&str], antonyms: &[&str]) -> String {
    let synonyms = synonyms
        .iter()
        .map(|term| format!("- [[{term}]]"))
        .collect::<Vec<_>>()
        .join("\n");
    let antonyms = antonyms
        .iter()
        .map(|term| format!("- [[{term}]]"))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        r#"---
word: {word}
part_of_speech: noun
elegance: 3
formality: 3
rarity: 3
---

## Definition

{definition}

## Synonyms

{synonyms}

## Antonyms

{antonyms}

## Examples

1. First example for {word}.
2. Second example for {word}.
3. Third example for {word}.
"#
    )
}

fn write_document(directory: &Path, file: &str, contents: &str) {
    fs::write(directory.join(file), contents).unwrap();
}

#[test]
fn indexes_searches_and_updates_incrementally() {
    let directory = temporary_dictionary("search");
    write_document(
        &directory,
        "serendipity.md",
        &document(
            "Serendipity",
            "The occurrence of a fortunate discovery by chance.",
            "Fortuity",
        ),
    );
    write_document(
        &directory,
        "luminous.md",
        &document(
            "Luminous",
            "Shedding a steady and generous light.",
            "Radiant",
        ),
    );

    let mut store = Store::open_in_memory().unwrap();
    let indexer = Indexer::new(&directory);
    let first = indexer.sync(&mut store).unwrap();
    assert_eq!(first.added, 2);
    assert_eq!(first.entries, 2);

    {
        let engine = SearchEngine::new(&store);
        let exact = engine.search("serendipity", 10).unwrap();
        assert_eq!(exact.hits[0].kind, MatchKind::Exact);
        assert_eq!(exact.hits[0].entry.word, "Serendipity");

        let prefix = engine.search("seren", 10).unwrap();
        assert!(
            prefix
                .hits
                .iter()
                .any(|hit| hit.kind == MatchKind::Prefix && hit.entry.word == "Serendipity")
        );

        let text = engine.search("fortunate discovery", 10).unwrap();
        assert!(
            text.hits
                .iter()
                .any(|hit| hit.kind == MatchKind::Text && hit.entry.word == "Serendipity")
        );

        let synonym = engine.search("fortuity", 10).unwrap();
        assert_eq!(synonym.hits[0].kind, MatchKind::Synonym);
        assert_eq!(synonym.hits[0].entry.word, "Serendipity");

        let typo = engine.search("serendipitty", 10).unwrap();
        assert_eq!(typo.hits[0].kind, MatchKind::Fuzzy);
        assert_eq!(typo.hits[0].entry.word, "Serendipity");
        assert_eq!(typo.corrections[0].distance, 1);

        let suggestions = engine.autocomplete("ser", 10).unwrap();
        assert_eq!(suggestions, ["Serendipity"]);

        assert_eq!(
            engine.lookup("SERENDIPITY").unwrap().unwrap().word,
            "Serendipity"
        );
    }

    let unchanged = indexer.sync(&mut store).unwrap();
    assert_eq!(unchanged.unchanged, 2);
    assert_eq!(unchanged.updated, 0);

    write_document(
        &directory,
        "serendipity.md",
        &document(
            "Serendipity",
            "A happy accident that produces an unexpected benefit.",
            "Fortuity",
        ),
    );
    let updated = indexer.sync(&mut store).unwrap();
    assert_eq!(updated.updated, 1);
    assert_eq!(updated.unchanged, 1);

    {
        let engine = SearchEngine::new(&store);
        let text = engine.search("unexpected benefit", 10).unwrap();
        assert!(
            text.hits
                .iter()
                .any(|hit| hit.entry.definition.contains("unexpected benefit"))
        );
    }

    fs::remove_file(directory.join("luminous.md")).unwrap();
    let removed = indexer.sync(&mut store).unwrap();
    assert_eq!(removed.removed, 1);
    assert_eq!(removed.entries, 1);
    assert!(store.stats().unwrap().entries == 1);

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn rejects_duplicate_words_without_partial_indexing() {
    let directory = temporary_dictionary("duplicate");
    write_document(
        &directory,
        "first.md",
        &document("Duplicate", "First definition.", "One"),
    );
    write_document(
        &directory,
        "second.md",
        &document("Duplicate", "Second definition.", "Two"),
    );

    let mut store = Store::open_in_memory().unwrap();
    let error = Indexer::new(&directory).sync(&mut store).unwrap_err();

    assert!(matches!(
        error,
        IndexError::Store(StoreError::DuplicateWord { .. })
    ));
    assert_eq!(store.stats().unwrap().entries, 0);

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn orders_competing_match_categories_predictably() {
    let directory = temporary_dictionary("ranking");
    write_document(
        &directory,
        "light.md",
        &rich_document(
            "Light",
            "Visible illumination that makes sight possible.",
            &[],
            &["Darkness"],
        ),
    );
    write_document(
        &directory,
        "luminous.md",
        &rich_document("Luminous", "Shedding a steady glow.", &["Light"], &["Dark"]),
    );
    write_document(
        &directory,
        "lightning.md",
        &rich_document(
            "Lightning",
            "A sudden electrical discharge during a storm.",
            &["Bolt"],
            &[],
        ),
    );
    write_document(
        &directory,
        "illuminate.md",
        &rich_document(
            "Illuminate",
            "To light something or make it clear.",
            &[],
            &["Obscure"],
        ),
    );

    let mut store = Store::open_in_memory().unwrap();
    Indexer::new(&directory).sync(&mut store).unwrap();

    let engine = SearchEngine::new(&store);
    let response = engine.search("light", 10).unwrap();
    let ordering = response
        .hits
        .iter()
        .map(|hit| (hit.kind, hit.entry.word.as_str()))
        .collect::<Vec<_>>();

    assert_eq!(
        ordering,
        [
            (MatchKind::Exact, "Light"),
            (MatchKind::Synonym, "Luminous"),
            (MatchKind::Prefix, "Lightning"),
            (MatchKind::Text, "Illuminate"),
        ]
    );

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn deleting_a_document_removes_every_derived_index() {
    let directory = temporary_dictionary("stale");
    write_document(
        &directory,
        "serendipity.md",
        &document(
            "Serendipity",
            "A fortunate discovery by chance.",
            "Fortuity",
        ),
    );
    write_document(
        &directory,
        "luminous.md",
        &rich_document(
            "Luminous",
            "Shedding a generous and steady light.",
            &["Radiant"],
            &["Dim"],
        ),
    );

    let mut store = Store::open_in_memory().unwrap();
    let indexer = Indexer::new(&directory);
    indexer.sync(&mut store).unwrap();
    fs::remove_file(directory.join("luminous.md")).unwrap();
    let report = indexer.sync(&mut store).unwrap();

    assert_eq!(report.removed, 1);
    assert_eq!(store.stats().unwrap().entries, 1);

    let engine = SearchEngine::new(&store);
    assert!(engine.lookup("Luminous").unwrap().is_none());
    assert!(engine.search("radiant", 10).unwrap().hits.is_empty());
    assert!(engine.search("generous", 10).unwrap().hits.is_empty());
    assert!(engine.search("luminuos", 10).unwrap().hits.is_empty());

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn indexes_nested_folders_and_skips_obsidian_state() {
    let directory = temporary_dictionary("nested");
    let nested = directory.join("s").join("se");
    fs::create_dir_all(&nested).unwrap();
    write_document(
        &nested,
        "serendipity.md",
        &document(
            "Serendipity",
            "A fortunate discovery by chance.",
            "Fortuity",
        ),
    );

    let hidden = directory.join(".obsidian");
    fs::create_dir_all(&hidden).unwrap();
    write_document(
        &hidden,
        "workspace-note.md",
        &document("Hidden", "This must not be indexed.", "Nowhere"),
    );

    let mut store = Store::open_in_memory().unwrap();
    let report = Indexer::new(&directory).sync(&mut store).unwrap();

    assert_eq!(report.entries, 1);
    assert_eq!(store.stats().unwrap().entries, 1);

    let engine = SearchEngine::new(&store);
    assert!(engine.lookup("Serendipity").unwrap().is_some());
    assert!(engine.lookup("Hidden").unwrap().is_none());

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn reindexes_after_entries_move_to_nested_folders() {
    let directory = temporary_dictionary("moved");
    write_document(
        &directory,
        "serendipity.md",
        &document(
            "Serendipity",
            "A fortunate discovery by chance.",
            "Fortuity",
        ),
    );

    let mut store = Store::open_in_memory().unwrap();
    let indexer = Indexer::new(&directory);
    indexer.sync(&mut store).unwrap();

    let nested = directory.join("s").join("se");
    fs::create_dir_all(&nested).unwrap();
    fs::rename(
        directory.join("serendipity.md"),
        nested.join("serendipity.md"),
    )
    .unwrap();
    let report = indexer.sync(&mut store).unwrap();

    assert_eq!(report.entries, 1);
    assert_eq!(store.stats().unwrap().entries, 1);
    assert!(SearchEngine::new(&store)
        .lookup("Serendipity")
        .unwrap()
        .is_some());

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn failed_reindex_preserves_the_previous_index() {
    let directory = temporary_dictionary("rollback");
    write_document(
        &directory,
        "serendipity.md",
        &document(
            "Serendipity",
            "A fortunate discovery by chance.",
            "Fortuity",
        ),
    );
    write_document(
        &directory,
        "luminous.md",
        &document("Luminous", "Shedding a steady light.", "Radiant"),
    );

    let mut store = Store::open_in_memory().unwrap();
    let indexer = Indexer::new(&directory);
    indexer.sync(&mut store).unwrap();

    write_document(&directory, "broken.md", "not a valid entry");
    let error = indexer.sync(&mut store).unwrap_err();
    assert!(matches!(error, IndexError::Parse { .. }));
    assert_eq!(store.stats().unwrap().entries, 2);

    {
        let engine = SearchEngine::new(&store);
        assert!(engine.lookup("Serendipity").unwrap().is_some());
        assert!(engine.lookup("Luminous").unwrap().is_some());
        assert!(
            engine
                .search("fortunate discovery", 10)
                .unwrap()
                .hits
                .iter()
                .any(|hit| hit.entry.word == "Serendipity")
        );
    }

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn duplicate_failure_preserves_the_previous_index() {
    let directory = temporary_dictionary("duplicate-rollback");
    write_document(
        &directory,
        "first.md",
        &document("Original", "The indexed definition.", "One"),
    );

    let mut store = Store::open_in_memory().unwrap();
    let indexer = Indexer::new(&directory);
    indexer.sync(&mut store).unwrap();

    write_document(
        &directory,
        "second.md",
        &document("Original", "A conflicting definition.", "Two"),
    );
    let error = indexer.sync(&mut store).unwrap_err();
    assert!(matches!(
        error,
        IndexError::Store(StoreError::DuplicateWord { .. })
    ));
    assert_eq!(store.stats().unwrap().entries, 1);

    let engine = SearchEngine::new(&store);
    assert_eq!(
        engine.lookup("Original").unwrap().unwrap().definition,
        "The indexed definition."
    );

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn detects_same_size_changes_through_modification_time() {
    let directory = temporary_dictionary("same-size");
    write_document(
        &directory,
        "entry.md",
        &document("Mutable", "Initial definition.", "One"),
    );

    let path = directory.join("entry.md");
    let original_size = fs::metadata(&path).unwrap().len();
    let mut store = Store::open_in_memory().unwrap();
    let indexer = Indexer::new(&directory);
    let first = indexer.sync(&mut store).unwrap();
    assert_eq!(first.added, 1);

    thread::sleep(Duration::from_millis(20));
    write_document(
        &directory,
        "entry.md",
        &document("Mutable", "Revised definition.", "One"),
    );
    assert_eq!(fs::metadata(&path).unwrap().len(), original_size);

    let report = indexer.sync(&mut store).unwrap();
    assert_eq!(report.updated, 1);
    let engine = SearchEngine::new(&store);
    assert_eq!(
        engine.lookup("Mutable").unwrap().unwrap().definition,
        "Revised definition."
    );

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn detects_same_size_and_mtime_changes_through_content_hash() {
    let directory = temporary_dictionary("content-hash");
    write_document(
        &directory,
        "entry.md",
        &document("Mutable", "Initial definition.", "One"),
    );

    let path = directory.join("entry.md");
    let original_modified = fs::metadata(&path).unwrap().modified().unwrap();
    let original_size = fs::metadata(&path).unwrap().len();
    let mut store = Store::open_in_memory().unwrap();
    let indexer = Indexer::new(&directory);
    indexer.sync(&mut store).unwrap();

    write_document(
        &directory,
        "entry.md",
        &document("Mutable", "Revised definition.", "One"),
    );
    assert_eq!(fs::metadata(&path).unwrap().len(), original_size);
    let file = OpenOptions::new().write(true).open(&path).unwrap();
    file.set_times(FileTimes::new().set_modified(original_modified))
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().modified().unwrap(),
        original_modified
    );

    let report = indexer.sync(&mut store).unwrap();
    assert_eq!(report.updated, 1);
    let engine = SearchEngine::new(&store);
    assert_eq!(
        engine.lookup("Mutable").unwrap().unwrap().definition,
        "Revised definition."
    );

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn classifies_relations_and_only_corrects_without_a_word_match() {
    let directory = temporary_dictionary("corrections");
    write_document(
        &directory,
        "bright.md",
        &rich_document("Bright", "Giving off much light.", &["Luminous"], &["Dim"]),
    );
    write_document(
        &directory,
        "luminous.md",
        &rich_document("Luminous", "Shedding a steady glow.", &["Bright"], &["Dim"]),
    );
    write_document(
        &directory,
        "dim.md",
        &rich_document("Dim", "Poorly lit.", &["Dark"], &["Bright"]),
    );

    let mut store = Store::open_in_memory().unwrap();
    Indexer::new(&directory).sync(&mut store).unwrap();
    let engine = SearchEngine::new(&store);

    let exact = engine.search("Luminous", 10).unwrap();
    assert_eq!(exact.hits[0].kind, MatchKind::Exact);
    assert_eq!(exact.hits[0].entry.word, "Luminous");
    assert!(exact.corrections.is_empty());
    assert!(
        exact
            .hits
            .iter()
            .any(|hit| hit.entry.word == "Bright" && hit.kind == MatchKind::Synonym)
    );

    let antonym = engine.search("dim", 10).unwrap();
    assert_eq!(antonym.hits[0].kind, MatchKind::Exact);
    assert_eq!(antonym.hits[0].entry.word, "Dim");
    assert!(
        antonym
            .hits
            .iter()
            .any(|hit| hit.entry.word == "Bright" && hit.kind == MatchKind::Antonym)
    );

    let typo = engine.search("luminus", 10).unwrap();
    assert_eq!(typo.hits[0].entry.word, "Luminous");
    assert_eq!(typo.hits[0].kind, MatchKind::Fuzzy);
    assert_eq!(
        typo.corrections,
        [Correction {
            word: "Luminous".to_owned(),
            distance: 1,
        }]
    );

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn lint_reports_parse_and_duplicate_errors() {
    let directory = temporary_dictionary("lint");
    write_document(
        &directory,
        "first.md",
        &document("Repeated", "First definition.", "One"),
    );
    write_document(
        &directory,
        "second.md",
        &document("Repeated", "Second definition.", "Two"),
    );
    write_document(&directory, "broken.md", "This is not a dictionary entry.");

    let report = Indexer::new(&directory).lint().unwrap();

    assert_eq!(report.checked, 3);
    assert_eq!(report.issues.len(), 2);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.message.contains("duplicate word"))
    );
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.message.contains("front matter"))
    );

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn migrates_an_old_database_without_losing_entries() {
    let directory = temporary_dictionary("migrate");
    let database = directory.join("legacy.db");

    {
        let connection = rusqlite::Connection::open(&database).unwrap();
        connection
            .execute_batch(
                r#"
                CREATE TABLE entries (
                    id INTEGER PRIMARY KEY,
                    path TEXT NOT NULL UNIQUE,
                    word TEXT NOT NULL,
                    word_folded TEXT NOT NULL UNIQUE,
                    part_of_speech TEXT NOT NULL,
                    elegance INTEGER NOT NULL,
                    formality INTEGER NOT NULL,
                    rarity INTEGER NOT NULL,
                    definition TEXT NOT NULL,
                    source TEXT,
                    examples TEXT NOT NULL,
                    mtime_ns INTEGER NOT NULL,
                    size_bytes INTEGER NOT NULL
                );
                CREATE TABLE entry_terms (
                    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
                    kind TEXT NOT NULL,
                    term TEXT NOT NULL,
                    folded TEXT NOT NULL,
                    PRIMARY KEY (entry_id, kind, term)
                ) WITHOUT ROWID;
                CREATE INDEX entry_terms_folded_idx ON entry_terms(folded);
                CREATE TABLE typo_keys (
                    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
                    delete_key TEXT NOT NULL,
                    PRIMARY KEY (entry_id, delete_key)
                ) WITHOUT ROWID;
                CREATE INDEX typo_keys_lookup_idx ON typo_keys(delete_key);
                CREATE VIRTUAL TABLE entry_fts USING fts5(
                    word, definition, synonyms, antonyms, examples, source,
                    tokenize = 'unicode61 remove_diacritics 2'
                );
                "#,
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO entries VALUES (
                    1, 'serendipity.md', 'Serendipity', 'serendipity', 'noun',
                    4, 3, 4, 'A fortunate discovery by chance.', NULL,
                    'One.\nTwo.\nThree.', 0, 0
                )",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO entry_terms VALUES (1, 'synonym', 'Fortuity', 'fortuity')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO entry_fts(rowid, word, definition, synonyms, antonyms, examples, source)
                 VALUES (1, 'Serendipity', 'A fortunate discovery by chance.',
                         'Fortuity', '', 'One.\nTwo.\nThree.', '')",
                [],
            )
            .unwrap();
        connection.pragma_update(None, "user_version", 0).unwrap();
    }

    let store = Store::open(&database).unwrap();
    assert_eq!(store.stats().unwrap().entries, 1);
    assert_eq!(store.stats().unwrap().synonyms, 1);

    let engine = SearchEngine::new(&store);
    assert_eq!(
        engine.lookup("SERENDIPITY").unwrap().unwrap().word,
        "Serendipity"
    );
    assert_eq!(
        engine.search("fortuity", 10).unwrap().hits[0].kind,
        MatchKind::Synonym
    );
    assert!(
        engine
            .search("fortunate discovery", 10)
            .unwrap()
            .hits
            .iter()
            .any(|hit| hit.kind == MatchKind::Text)
    );
    assert_eq!(
        engine.search("serendipitty", 10).unwrap().hits[0].kind,
        MatchKind::Fuzzy
    );

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn typo_candidates_match_brute_force() {
    let directory = temporary_dictionary("typo-brute-force");
    let words = [
        "Cat",
        "Cot",
        "Cut",
        "Cart",
        "Cast",
        "Coat",
        "Dog",
        "Doge",
        "Dogs",
        "A",
        "An",
        "Ant",
        "Apple",
        "Apply",
        "Application",
        "Serendipity",
        "Serendipitous",
        "Serendipitously",
        "Élan",
        "Elan",
    ];

    for (index, word) in words.iter().enumerate() {
        write_document(
            &directory,
            &format!("entry_{index:03}.md"),
            &document(
                word,
                &format!("Definition for {word}."),
                &format!("syn{index}"),
            ),
        );
    }

    let mut store = Store::open_in_memory().unwrap();
    Indexer::new(&directory).sync(&mut store).unwrap();
    let engine = SearchEngine::new(&store);

    for query in [
        "ct",
        "catt",
        "cotx",
        "dogsx",
        "aple",
        "anx",
        "serendipitty",
        "serendipitousx",
        "élanx",
    ] {
        let folded = query.to_lowercase();
        let length = folded.chars().count();
        let distance_limit = if length < 5 { 1 } else { 2 };

        let mut expected = words
            .iter()
            .filter_map(|word| {
                let candidate = word.to_lowercase();
                if !(length.saturating_sub(distance_limit)..=length + distance_limit)
                    .contains(&candidate.chars().count())
                {
                    return None;
                }
                let distance = test_levenshtein(&folded, &candidate);
                (distance <= distance_limit).then_some(Correction {
                    word: (*word).to_owned(),
                    distance,
                })
            })
            .collect::<Vec<_>>();
        expected.sort_by(|left, right| {
            left.distance
                .cmp(&right.distance)
                .then_with(|| left.word.to_lowercase().cmp(&right.word.to_lowercase()))
        });
        expected.truncate(5);

        let actual = engine.search(query, 10).unwrap().corrections;
        assert_eq!(actual, expected, "typo corrections differed for {query:?}");
    }

    drop(store);
    fs::remove_dir_all(directory).unwrap();
}

fn test_levenshtein(left: &str, right: &str) -> usize {
    let left = left.chars().collect::<Vec<_>>();
    let right = right.chars().collect::<Vec<_>>();
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    let mut current = vec![0; right.len() + 1];

    for (left_index, left_character) in left.iter().enumerate() {
        current[0] = left_index + 1;
        for (right_index, right_character) in right.iter().enumerate() {
            let substitution =
                previous[right_index] + usize::from(left_character != right_character);
            let insertion = current[right_index] + 1;
            let deletion = previous[right_index + 1] + 1;
            current[right_index + 1] = substitution.min(insertion).min(deletion);
        }
        std::mem::swap(&mut previous, &mut current);
    }

    previous[right.len()]
}
