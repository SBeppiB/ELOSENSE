//! Release-mode benchmark for indexing and search.
//!
//! Run with:
//!     cargo bench
//!     cargo bench -- 100000
//!     ELOSENSE_BENCH_ENTRIES=1000000 cargo bench
//!
//! The benchmark creates a temporary synthetic dictionary of realistic-length
//! words and a file-backed SQLite database, so timings include realistic SQLite
//! I/O. These figures are for synthetic data, not a real dictionary corpus.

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

    let update_count = entry_count.min(100);
    for index in 0..update_count {
        let word = word(index);
        let definition = format!(
            "An incrementally revised synthetic definition for local dictionary entry {index:07}."
        );
        fs::write(dictionary.join(file_name(index)), document(&word, &definition, index)).unwrap();
    }
    let start = Instant::now();
    let report = indexer.sync(&mut store).unwrap();
    print_duration("incremental update", start.elapsed(), update_count as u64);
    assert_eq!(report.updated, update_count);

    let engine = SearchEngine::new(&store);
    let exact_query = word(42);
    report_latency(
        "exact search",
        benchmark(2_000, || {
            black_box(engine.search(black_box(&exact_query), 10).unwrap());
        }),
    );

    let prefix_query = exact_query.chars().take(7).collect::<String>();
    report_latency(
        "prefix search",
        benchmark(1_000, || {
            black_box(engine.search(black_box(&prefix_query), 10).unwrap());
        }),
    );

    report_latency(
        "autocomplete",
        benchmark(2_000, || {
            black_box(engine.autocomplete(black_box(&prefix_query), 10).unwrap());
        }),
    );

    let definition_query = format!("synthetic definition {:07}", 42);
    report_latency(
        "definition search",
        benchmark(300, || {
            black_box(engine.search(black_box(&definition_query), 10).unwrap());
        }),
    );

    let synonym_query = synonym(42);
    report_latency(
        "synonym lookup",
        benchmark(1_000, || {
            black_box(engine.search(black_box(&synonym_query), 10).unwrap());
        }),
    );

    let typo_query = typo_word(42);
    report_latency(
        "typo search",
        benchmark(300, || {
            black_box(engine.search(black_box(&typo_query), 10).unwrap());
        }),
    );

    let delete_count = entry_count.min(100);
    for index in (entry_count - delete_count)..entry_count {
        fs::remove_file(dictionary.join(file_name(index))).unwrap();
    }
    let start = Instant::now();
    let report = indexer.sync(&mut store).unwrap();
    print_duration("incremental delete", start.elapsed(), delete_count as u64);
    assert_eq!(report.removed, delete_count);

    println!();
    println!("peak RSS: {:.2} MiB", peak_rss_bytes() as f64 / (1024.0 * 1024.0));
    println!(
        "database while open: {:.2} MiB (main {}, wal {}, shm {})",
        open_database_size(&database) as f64 / (1024.0 * 1024.0),
        format_mib(file_size(&database)),
        format_mib(file_size(&sidecar(&database, "-wal"))),
        format_mib(file_size(&sidecar(&database, "-shm"))),
    );
    println!(
        "markdown dictionary: {:.2} MiB",
        directory_size(&dictionary) as f64 / (1024.0 * 1024.0)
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
        "ELOSENSE benchmark: {entry_count} synthetic entries, {}",
        if cfg!(debug_assertions) {
            "debug build (run with `cargo bench` for release)"
        } else {
            "release build"
        }
    );
    println!("{:<22} {:>14} {:>14}", "operation", "total", "per call");
    println!("{}", "-".repeat(54));
}

fn print_duration(label: &str, elapsed: Duration, operations: u64) {
    println!(
        "{label:<22} {:>14} {:>14}",
        format!("{:.2} ms", elapsed.as_secs_f64() * 1_000.0),
        format!(
            "{:.2} us",
            elapsed.as_secs_f64() * 1_000_000.0 / operations as f64
        )
    );
}

fn benchmark(iterations: u32, mut operation: impl FnMut()) -> Vec<Duration> {
    for _ in 0..iterations.min(25) {
        operation();
    }

    let mut samples = Vec::with_capacity(iterations as usize);
    for _ in 0..iterations {
        let start = Instant::now();
        operation();
        samples.push(start.elapsed());
    }
    samples
}

fn report_latency(label: &str, mut samples: Vec<Duration>) {
    samples.sort_unstable();
    let p50 = percentile(&samples, 0.50);
    let p95 = percentile(&samples, 0.95);
    println!(
        "{label:<22} p50 {:>9} p95 {:>9}",
        format_duration(p50),
        format_duration(p95)
    );
}

fn percentile(samples: &[Duration], fraction: f64) -> Duration {
    if samples.is_empty() {
        return Duration::ZERO;
    }
    let index = ((samples.len() - 1) as f64 * fraction).round() as usize;
    samples[index]
}

fn format_duration(duration: Duration) -> String {
    let micros = duration.as_secs_f64() * 1_000_000.0;
    if micros >= 1_000.0 {
        format!("{:.2} ms", micros / 1_000.0)
    } else {
        format!("{micros:.1} us")
    }
}

fn populate(dictionary: &Path, entry_count: usize) {
    for index in 0..entry_count {
        let word = word(index);
        let definition = format!(
            "A synthetic definition used to benchmark local dictionary search entry {index:07}."
        );
        fs::write(
            dictionary.join(file_name(index)),
            document(&word, &definition, index),
        )
        .unwrap();
    }
}

fn document(word: &str, definition: &str, index: usize) -> String {
    let synonym = synonym(index);
    let antonym = antonym(index);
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

- [[{antonym}]]

## Examples

1. A synthetic example for {word}.
2. Another synthetic example for {word}.
3. A final synthetic example for {word}.
"#
    )
}

/// Deterministic pseudo-words with a realistic 10-14 character length. The
/// numeric component keeps every word unique and supports five million entries.
fn word(index: usize) -> String {
    const SUFFIXES: [&str; 8] = ["a", "el", "ion", "ence", "ity", "ous", "ary", "um"];
    format!("syn{index:07}{}", SUFFIXES[index % SUFFIXES.len()])
}

fn synonym(index: usize) -> String {
    format!("relatedterm{index:07}")
}

fn antonym(index: usize) -> String {
    format!("unrelatedterm{index:07}")
}

fn typo_word(index: usize) -> String {
    let mut word = word(index);
    let last = word.pop().unwrap();
    word.push(if last == 'x' { 'y' } else { 'x' });
    word
}

fn file_name(index: usize) -> String {
    format!("entry_{index:07}.md")
}

fn temporary_directory() -> PathBuf {
    let directory = std::env::temp_dir().join(format!("elosense-bench-{}", process::id()));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn open_database_size(database: &Path) -> u64 {
    file_size(database)
        + file_size(&sidecar(database, "-wal"))
        + file_size(&sidecar(database, "-shm"))
}

fn database_size(database: &Path) -> u64 {
    file_size(database) + file_size(&sidecar(database, "-wal"))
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

#[cfg(windows)]
fn peak_rss_bytes() -> u64 {
    use std::ffi::c_void;

    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
    }

    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
    }

    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };

    // SAFETY: both calls receive valid pointers and the structure size that
    // the Windows API expects.
    unsafe {
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            counters.cb,
        ) != 0
        {
            counters.peak_working_set_size as u64
        } else {
            0
        }
    }
}

#[cfg(target_os = "linux")]
fn peak_rss_bytes() -> u64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                let rest = line.strip_prefix("VmHWM:")?;
                let kilobytes = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                Some(kilobytes * 1024)
            })
        })
        .unwrap_or(0)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn peak_rss_bytes() -> u64 {
    0
}
