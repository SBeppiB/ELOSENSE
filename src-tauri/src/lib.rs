//! Tauri commands exposing the ELOSENSE library to the desktop interface.
//!
//! The frontend never touches SQLite or Markdown directly. Every command
//! delegates to the existing library, so search behaviour stays identical to
//! the command-line interface.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use elosense::{
    Entry, IndexReport, Indexer, MatchKind, SearchEngine, SearchResponse, Store, StoreStats,
};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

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

fn resolve_paths(app: &AppHandle) -> (PathBuf, PathBuf) {
    let data_directory = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."));
    let _ = fs::create_dir_all(&data_directory);

    let dictionary = if let Some(configured) = env::var_os("ELOSENSE_DICTIONARY") {
        PathBuf::from(configured)
    } else {
        let local = PathBuf::from("dictionary");
        if local.is_dir() {
            local
        } else {
            let fallback = data_directory.join("dictionary");
            let _ = fs::create_dir_all(&fallback);
            fallback
        }
    };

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
            index_dictionary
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
