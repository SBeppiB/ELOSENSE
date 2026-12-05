//! Tauri commands exposing the ELOSENSE library to the desktop interface.
//!
//! The frontend never touches SQLite or Markdown directly. Every command
//! delegates to the existing library, so search behaviour stays identical to
//! the command-line interface.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use elosense::{
    Entry, IndexReport, Indexer, MatchKind, SearchEngine, SearchResponse, Store, StoreStats,
};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

/// WordNet 3.0, preprocessed into one tab-separated word per line. The data is
/// compiled into the executable so importing works with no Python, no external
/// files, and no network.
const WORDNET_TSV: &str = include_str!("../data/wordnet.tsv");

struct AppState {
    dictionary: PathBuf,
    database: PathBuf,
    writer: Mutex<Store>,
    reader: Mutex<Store>,
    last_index: Mutex<Option<IndexSummary>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryDto {
    word: String,
    part_of_speech: String,
    elegance: u8,
    formality: u8,
    rarity: u8,
    definition: String,
    synonyms: Vec<String>,
    antonyms: Vec<String>,
    examples: Vec<String>,
    source: Option<String>,
}

impl From<Entry> for EntryDto {
    fn from(entry: Entry) -> Self {
        Self {
            word: entry.word,
            part_of_speech: entry.part_of_speech,
            elegance: entry.elegance,
            formality: entry.formality,
            rarity: entry.rarity,
            definition: entry.definition,
            synonyms: entry.synonyms,
            antonyms: entry.antonyms,
            examples: entry.examples,
            source: entry.source,
        }
    }
}

#[derive(Serialize)]
struct HitDto {
    entry: EntryDto,
    kind: &'static str,
}

#[derive(Serialize)]
struct CorrectionDto {
    word: String,
    distance: usize,
}

#[derive(Serialize)]
struct SearchDto {
    hits: Vec<HitDto>,
    corrections: Vec<CorrectionDto>,
}

impl From<SearchResponse> for SearchDto {
    fn from(response: SearchResponse) -> Self {
        Self {
            hits: response
                .hits
                .into_iter()
                .map(|hit| HitDto {
                    entry: hit.entry.into(),
                    kind: kind_label(hit.kind),
                })
                .collect(),
            corrections: response
                .corrections
                .into_iter()
                .map(|correction| CorrectionDto {
                    word: correction.word,
                    distance: correction.distance,
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexSummary {
    added: usize,
    updated: usize,
    unchanged: usize,
    removed: usize,
    entries: u64,
    duration_ms: u64,
}

impl From<IndexReport> for IndexSummary {
    fn from(report: IndexReport) -> Self {
        Self {
            added: report.added,
            updated: report.updated,
            unchanged: report.unchanged,
            removed: report.removed,
            entries: report.entries,
            duration_ms: 0,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatsDto {
    entries: u64,
    synonyms: u64,
    antonyms: u64,
}

impl From<StoreStats> for StatsDto {
    fn from(stats: StoreStats) -> Self {
        Self {
            entries: stats.entries,
            synonyms: stats.synonyms,
            antonyms: stats.antonyms,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportSummary {
    imported: usize,
    skipped: usize,
    entries: u64,
    duration_ms: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusDto {
    stats: StatsDto,
    dictionary_path: String,
    database_path: String,
    database_bytes: u64,
    dictionary_exists: bool,
    last_index: Option<IndexSummary>,
}

fn kind_label(kind: MatchKind) -> &'static str {
    kind.label()
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

fn database_size(database: &Path) -> u64 {
    let mut size = file_size(database);
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = database.as_os_str().to_owned();
        sidecar.push(suffix);
        size += file_size(Path::new(&sidecar));
    }
    size
}

fn dictionary_below(base: &Path) -> Option<PathBuf> {
    let candidate = base.join("dictionary");
    candidate.is_dir().then_some(candidate)
}

fn resolve_dictionary(data_directory: &Path) -> PathBuf {
    if let Some(configured) = env::var_os("ELOSENSE_DICTIONARY") {
        return PathBuf::from(configured);
    }

    // Check the working directory and a few ancestors. This covers `tauri dev`
    // (working directory is the repository or `src-tauri`) as well as launching
    // the built executable directly.
    if let Ok(current) = env::current_dir() {
        for base in current.ancestors().take(6) {
            if let Some(found) = dictionary_below(base) {
                return found;
            }
        }
    }

    if let Ok(executable) = env::current_exe() {
        if let Some(directory) = executable.parent() {
            for base in directory.ancestors().take(6) {
                if let Some(found) = dictionary_below(base) {
                    return found;
                }
            }
        }
    }

    let fallback = data_directory.join("dictionary");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

fn resolve_paths(app: &AppHandle) -> (PathBuf, PathBuf) {
    let data_directory = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."));
    let _ = fs::create_dir_all(&data_directory);

    let dictionary = resolve_dictionary(&data_directory);
    let database = env::var_os("ELOSENSE_DB")
        .map(PathBuf::from)
        .unwrap_or_else(|| data_directory.join("elosense.db"));

    (dictionary, database)
}

fn lock_reader(state: &AppState) -> Result<std::sync::MutexGuard<'_, Store>, String> {
    state
        .reader
        .lock()
        .map_err(|_| "the dictionary index is unavailable".to_owned())
}

fn lock_writer(state: &AppState) -> Result<std::sync::MutexGuard<'_, Store>, String> {
    state
        .writer
        .lock()
        .map_err(|_| "the dictionary index is unavailable".to_owned())
}

#[tauri::command]
async fn search(
    state: State<'_, AppState>,
    query: String,
    limit: usize,
) -> Result<SearchDto, String> {
    let store = lock_reader(&state)?;
    let engine = SearchEngine::new(&store);
    engine
        .search(&query, limit)
        .map(SearchDto::from)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn autocomplete(
    state: State<'_, AppState>,
    prefix: String,
    limit: usize,
) -> Result<Vec<String>, String> {
    let store = lock_reader(&state)?;
    let engine = SearchEngine::new(&store);
    engine
        .autocomplete(&prefix, limit)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn lookup(state: State<'_, AppState>, word: String) -> Result<Option<EntryDto>, String> {
    let store = lock_reader(&state)?;
    let engine = SearchEngine::new(&store);
    engine
        .lookup(&word)
        .map(|entry| entry.map(EntryDto::from))
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn status(state: State<'_, AppState>) -> Result<StatusDto, String> {
    let stats = {
        let store = lock_reader(&state)?;
        store.stats().map_err(|error| error.to_string())?
    };
    let last_index = state
        .last_index
        .lock()
        .map_err(|_| "index status is unavailable".to_owned())?
        .clone();

    Ok(StatusDto {
        stats: stats.into(),
        dictionary_path: display_path(&state.dictionary),
        database_path: display_path(&state.database),
        database_bytes: database_size(&state.database),
        dictionary_exists: state.dictionary.is_dir(),
        last_index,
    })
}

#[tauri::command]
async fn index_dictionary(app: AppHandle) -> Result<IndexSummary, String> {
    tauri::async_runtime::spawn_blocking(move || index_blocking(&app))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn import_wordnet(app: AppHandle, limit: usize) -> Result<ImportSummary, String> {
    tauri::async_runtime::spawn_blocking(move || import_wordnet_blocking(&app, limit))
        .await
        .map_err(|error| error.to_string())?
}

fn import_wordnet_blocking(app: &AppHandle, limit: usize) -> Result<ImportSummary, String> {
    let state = app.state::<AppState>();
    let start = Instant::now();
    fs::create_dir_all(&state.dictionary)
        .map_err(|error| format!("{}: {error}", state.dictionary.display()))?;

    let mut store = lock_writer(&state)?;
    let mut existing = store.word_set().map_err(|error| error.to_string())?;

    let mut imported = 0usize;
    let mut skipped = 0usize;

    for line in WORDNET_TSV.lines() {
        if limit > 0 && imported >= limit {
            break;
        }

        let mut fields = line.split('\t');
        let (Some(rank), Some(word), Some(part_of_speech), Some(definition)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Some(synonyms), Some(antonyms), Some(examples), Some(rarity)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };

        let word = word.trim();
        if word.is_empty() {
            continue;
        }
        let folded = word.to_lowercase();
        if existing.contains(&folded) {
            skipped += 1;
            continue;
        }

        let letters: String = word
            .chars()
            .filter(|character| character.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let mut characters = letters.chars();
        let Some(first) = characters.next() else {
            continue;
        };
        let mut folder = state.dictionary.join(first.to_string());
        if let Some(second) = characters.next() {
            folder = folder.join(format!("{first}{second}"));
        }
        fs::create_dir_all(&folder)
            .map_err(|error| format!("{}: {error}", folder.display()))?;

        let slug: String = word
            .to_lowercase()
            .chars()
            .map(|character| {
                if character.is_alphanumeric() {
                    character
                } else {
                    '-'
                }
            })
            .collect();
        let slug = slug.trim_matches('-');
        let slug = if slug.is_empty() {
            format!("word-{rank}")
        } else {
            slug.to_owned()
        };

        let mut target = folder.join(format!("{slug}.md"));
        if target.exists() {
            target = folder.join(format!("{slug}-{rank}.md"));
        }
        if target.exists() {
            skipped += 1;
            continue;
        }

        let rarity: u8 = rarity.trim().parse().unwrap_or(3).clamp(1, 5);
        let mut content = String::new();
        let _ = writeln!(content, "---");
        let _ = writeln!(content, "word: {word}");
        let _ = writeln!(content, "part_of_speech: {}", part_of_speech.trim());
        let _ = writeln!(content, "elegance: 3");
        let _ = writeln!(content, "formality: 3");
        let _ = writeln!(content, "rarity: {rarity}");
        let _ = writeln!(content, "---");
        let _ = writeln!(content);
        let _ = writeln!(content, "# {word}");
        let _ = writeln!(content);
        let _ = writeln!(content, "## Definition");
        let _ = writeln!(content);
        let _ = writeln!(content, "{}", definition.trim());

        let synonyms = synonyms.trim();
        if !synonyms.is_empty() {
            let _ = writeln!(content);
            let _ = writeln!(content, "## Synonyms");
            let _ = writeln!(content);
            for term in synonyms.split('|').filter(|term| !term.trim().is_empty()) {
                let term = term.replace('[', "").replace(']', "");
                let _ = writeln!(content, "- [[{}]]", term.trim());
            }
        }

        let antonyms = antonyms.trim();
        if !antonyms.is_empty() {
            let _ = writeln!(content);
            let _ = writeln!(content, "## Antonyms");
            let _ = writeln!(content);
            for term in antonyms.split('|').filter(|term| !term.trim().is_empty()) {
                let term = term.replace('[', "").replace(']', "");
                let _ = writeln!(content, "- [[{}]]", term.trim());
            }
        }

        let examples = examples.trim();
        if !examples.is_empty() {
            let _ = writeln!(content);
            let _ = writeln!(content, "## Examples");
            let _ = writeln!(content);
            for (index, example) in examples
                .split('|')
                .filter(|example| !example.trim().is_empty())
                .take(3)
                .enumerate()
            {
                let _ = writeln!(content, "{}. {}", index + 1, example.trim());
            }
        }

        let _ = writeln!(content);
        let _ = writeln!(content, "## Source");
        let _ = writeln!(content);
        let _ = writeln!(
            content,
            "*WordNet 3.0* — Princeton University, batch rank {rank}"
        );

        fs::write(&target, content)
            .map_err(|error| format!("{}: {error}", target.display()))?;
        existing.insert(folded);
        imported += 1;
    }

    let (entries, duration_ms) = if imported > 0 {
        let report = Indexer::new(&state.dictionary)
            .sync(&mut store)
            .map_err(|error| error.to_string())?;
        let entries = report.entries;
        let duration_ms = start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let summary = IndexSummary {
            duration_ms,
            ..IndexSummary::from(report)
        };
        *state
            .last_index
            .lock()
            .map_err(|_| "index status is unavailable".to_owned())? = Some(summary);
        (entries, duration_ms)
    } else {
        let entries = store.stats().map_err(|error| error.to_string())?.entries;
        (entries, start.elapsed().as_millis().min(u64::MAX as u128) as u64)
    };

    Ok(ImportSummary {
        imported,
        skipped,
        entries,
        duration_ms,
    })
}

fn index_blocking(app: &AppHandle) -> Result<IndexSummary, String> {
    let state = app.state::<AppState>();
    let start = Instant::now();
    let report = {
        let mut store = lock_writer(&state)?;
        Indexer::new(&state.dictionary)
            .sync(&mut store)
            .map_err(|error| error.to_string())?
    };
    let summary = IndexSummary {
        duration_ms: start.elapsed().as_millis().min(u64::MAX as u128) as u64,
        ..IndexSummary::from(report)
    };

    *state
        .last_index
        .lock()
        .map_err(|_| "index status is unavailable".to_owned())? = Some(summary.clone());

    Ok(summary)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let (dictionary, database) = resolve_paths(app.handle());
            // A separate reader keeps search responsive while an indexing pass
            // holds the write transaction. Both connections target the same
            // SQLite file; WAL lets readers continue on the last committed
            // snapshot.
            let writer = Store::open(&database)?;
            let reader = Store::open(&database)?;

            app.manage(AppState {
                dictionary,
                database,
                writer: Mutex::new(writer),
                reader: Mutex::new(reader),
                last_index: Mutex::new(None),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            search,
            autocomplete,
            lookup,
            status,
            index_dictionary,
            import_wordnet
        ])
        .run(tauri::generate_context!())
        .expect("error while running ELOSENSE");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_dto_uses_the_frontend_field_names() {
        let entry = EntryDto {
            word: "Halcyon".to_owned(),
            part_of_speech: "adjective".to_owned(),
            elegance: 5,
            formality: 4,
            rarity: 4,
            definition: "Idyllically calm.".to_owned(),
            synonyms: vec!["Serene".to_owned()],
            antonyms: vec!["Turbulent".to_owned()],
            examples: vec!["One.".to_owned(), "Two.".to_owned(), "Three.".to_owned()],
            source: None,
        };

        let value = serde_json::to_value(entry).unwrap();
        assert_eq!(value["partOfSpeech"], "adjective");
        assert!(value.get("part_of_speech").is_none());
        assert_eq!(value["examples"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn index_summary_serializes_duration_in_camel_case() {
        let summary = IndexSummary {
            added: 1,
            updated: 2,
            unchanged: 3,
            removed: 4,
            entries: 10,
            duration_ms: 25,
        };

        let value = serde_json::to_value(summary).unwrap();
        assert_eq!(value["durationMs"], 25);
        assert!(value.get("duration_ms").is_none());
    }
}
