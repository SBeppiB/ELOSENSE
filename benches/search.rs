//! Release-mode benchmark for indexing and search.
//!
//! Run with:
//!     cargo bench
//!
//! The benchmark creates a temporary dictionary of synthetic entries and a
//! file-backed SQLite database, so timings include realistic SQLite I/O.

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Duration, Instant};

use elosense::{Indexer, SearchEngine, Store};

const DEFAULT_ENTRY_COUNT: usize = 5_000;

fn main() {
    let entry_count = entry_count_from_arguments();
    let root = temporary_directory();
    let dictionary = root.join("dictionary");
    let database = root.join("elosense.db");
    fs::create_dir_all(&dictionary).unwrap();

    print_header(entry_count);
    populate(&dictionary, entry_count);

    let mut store = Store::open(&database).unwrap();
    let indexer = Indexer::new(&dictionary);

    let start = Instant::now();
    let report = indexer.sync(&mut store).unwrap();
    print_duration("full index", start.elapsed(), entry_count as u64);
    assert_eq!(report.entries as usize, entry_count);

    let start = Instant::now();
    let report = indexer.sync(&mut store).unwrap();
    print_duration("reindex unchanged", start.elapsed(), entry_count as u64);
    assert_eq!(report.unchanged, entry_count);

    let engine = SearchEngine::new(&store);
    let exact_query = word(42);
    benchmark("exact search", 1_000, || {
        black_box(engine.search(black_box(&exact_query), 10).unwrap());
    });

    let prefix_query = "syntheticword004".to_owned();
    benchmark("prefix search", 500, || {
        black_box(engine.search(black_box(&prefix_query), 10).unwrap());
    });

    let suggestion_query = "syntheticword00".to_owned();
    benchmark("autocomplete", 1_000, || {
        black_box(
            engine
                .autocomplete(black_box(&suggestion_query), 10)
                .unwrap(),
        );
    });

    let definition_query = "synthetic definition 00042".to_owned();
    benchmark("definition search", 200, || {
        black_box(engine.search(black_box(&definition_query), 10).unwrap());
    });

    let synonym_query = "relatedterm00042".to_owned();
    benchmark("synonym lookup", 500, || {
        black_box(engine.search(black_box(&synonym_query), 10).unwrap());
    });

    let typo_query = "synthetixword00042".to_owned();
    benchmark("typo search", 200, || {
        black_box(engine.search(black_box(&typo_query), 10).unwrap());
    });

    let open_database_size = database_size(&database);
    let dictionary_size = directory_size(&dictionary);
    println!();
    println!(
        "database while open: {:.2} MiB (main {}, wal {}, shm {}), markdown: {:.2} MiB",
        open_database_size as f64 / (1024.0 * 1024.0),
        format_mib(file_size(&database)),
        format_mib(file_size(&sidecar(&database, "-wal"))),
        format_mib(file_size(&sidecar(&database, "-shm"))),
        dictionary_size as f64 / (1024.0 * 1024.0)
    );

    drop(store);
    println!(
        "database after close: {:.2} MiB",
        database_size(&database) as f64 / (1024.0 * 1024.0)
    );
    fs::remove_dir_all(root).unwrap();
}

fn entry_count_from_arguments() -> usize {
    let argument = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("ELOSENSE_BENCH_ENTRIES").ok());

    argument
        .as_deref()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_ENTRY_COUNT)
}

fn print_header(entry_count: usize) {
    println!(
        "ELOSENSE benchmark: {entry_count} entries, {}",
        if cfg!(debug_assertions) {
            "debug build (run with `cargo bench` for release)"
        } else {
            "release build"
        }
    );
    println!("{:<20} {:>14} {:>14}", "operation", "total", "per call");
    println!("{}", "-".repeat(52));
}

fn print_duration(label: &str, elapsed: Duration, operations: u64) {
    println!(
        "{label:<20} {:>14} {:>14}",
        format!("{:.2} ms", elapsed.as_secs_f64() * 1_000.0),
        format!(
            "{:.2} us",
            elapsed.as_secs_f64() * 1_000_000.0 / operations as f64
        )
    );
}

fn benchmark(mut label: &str, iterations: u32, mut operation: impl FnMut()) {
    if label.len() > 20 {
        label = "<long operation>";
    }

    let start = Instant::now();
    for _ in 0..iterations {
        operation();
    }
    let elapsed = start.elapsed();
    println!(
        "{label:<20} {:>14} {:>14}",
        format!("{:.2} ms", elapsed.as_secs_f64() * 1_000.0),
        format!(
            "{:.2} us",
            elapsed.as_secs_f64() * 1_000_000.0 / iterations as f64
        )
    );
}

fn populate(dictionary: &Path, entry_count: usize) {
    for index in 0..entry_count {
        let word = word(index);
        let definition = format!(
            "A synthetic definition used to benchmark local dictionary search entry {index:05}."
        );
        let synonym = format!("relatedterm{index:05}");
        let document = format!(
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

- [[unrelatedterm{index:05}]]

## Examples

1. A synthetic example for {word}.
2. Another synthetic example for {word}.
3. A final synthetic example for {word}.
"#
        );
        fs::write(dictionary.join(format!("entry_{index:05}.md")), document).unwrap();
    }
}

fn word(index: usize) -> String {
    format!("syntheticword{index:05}")
}

fn temporary_directory() -> PathBuf {
    let directory = std::env::temp_dir().join(format!("elosense-bench-{}", process::id()));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn database_size(database: &Path) -> u64 {
    file_size(database)
        + file_size(&sidecar(database, "-wal"))
        + file_size(&sidecar(database, "-shm"))
}

fn sidecar(database: &Path, suffix: &str) -> PathBuf {
    let mut path = database.as_os_str().to_owned();
    path.push(suffix);
    PathBuf::from(path)
}

fn format_mib(bytes: u64) -> String {
    format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
}

fn directory_size(directory: &Path) -> u64 {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directory_size(&path)
            } else {
                file_size(&path)
            }
        })
        .sum()
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}
