use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use elosense::{Entry, Indexer, MatchKind, SearchEngine, SearchResponse, Store};

const DEFAULT_DICTIONARY: &str = "dictionary";
const DEFAULT_DATABASE: &str = "elosense.db";
const DEFAULT_LIMIT: usize = 10;

const USAGE: &str = "\
ELOSENSE - a local dictionary search engine

USAGE:
    elosense <command> [query] [options]

COMMANDS:
    index               Synchronize the SQLite index with the dictionary
    search <query>      Search words, relations, definitions, and examples
    suggest <prefix>    List words beginning with a prefix
    show <word>         Show one exact entry
    stats               Show index counts
    lint                Validate the Markdown dictionary
    organize            Move entries into nested letter folders for Obsidian
    help                Show this help

OPTIONS:
    --dict <directory>  Dictionary directory (default: ./dictionary)
    --db <file>         SQLite database (default: ./elosense.db)
    --limit <number>    Maximum results or suggestions (default: 10)
";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let options = parse_args(env::args().skip(1).collect())?;

    match options.command {
        Command::Help => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        Command::Index => {
            let mut store = open_store(&options)?;
            let report = Indexer::new(&options.dictionary)
                .sync(&mut store)
                .map_err(|error| error.to_string())?;

            println!(
                "Indexed {} entries: {} added, {} updated, {} removed, {} unchanged.",
                report.entries, report.added, report.updated, report.removed, report.unchanged
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Search => {
            let store = open_store(&options)?;
            let engine = SearchEngine::new(&store);
            let response = engine
                .search(&options.query, options.limit)
                .map_err(|error| error.to_string())?;
            print_search(&response);
            Ok(ExitCode::SUCCESS)
        }
        Command::Suggest => {
            let store = open_store(&options)?;
            let engine = SearchEngine::new(&store);
            let words = engine
                .autocomplete(&options.query, options.limit)
                .map_err(|error| error.to_string())?;

            for word in words {
                println!("{word}");
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Show => {
            let store = open_store(&options)?;
            let engine = SearchEngine::new(&store);
            match engine
                .lookup(&options.query)
                .map_err(|error| error.to_string())?
            {
                Some(entry) => {
                    print_entry(&entry);
                    Ok(ExitCode::SUCCESS)
                }
                None => Err(format!("no entry for `{}`", options.query)),
            }
        }
        Command::Stats => {
            let store = open_store(&options)?;
            let stats = store.stats().map_err(|error| error.to_string())?;
            println!("entries:  {}", stats.entries);
            println!("synonyms: {}", stats.synonyms);
            println!("antonyms: {}", stats.antonyms);
            Ok(ExitCode::SUCCESS)
        }
        Command::Organize => {
            let moved = organize_dictionary(&options.dictionary)?;
            println!(
                "Organized {moved} entries into nested folders in {}.",
                options.dictionary.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Lint => {
            let report = Indexer::new(&options.dictionary)
                .lint()
                .map_err(|error| error.to_string())?;

            for issue in &report.issues {
                println!("{}: {}", issue.path, issue.message);
            }

            if report.issues.is_empty() {
                println!("Checked {} entries. No issues.", report.checked);
                Ok(ExitCode::SUCCESS)
            } else {
                println!(
                    "Checked {} entries. {} issue(s) found.",
                    report.checked,
                    report.issues.len()
                );
                Ok(ExitCode::FAILURE)
            }
        }
    }
}

fn open_store(options: &Options) -> Result<Store, String> {
    Store::open(&options.database).map_err(|error| error.to_string())
}

/// Moves every Markdown entry into a two-level folder based on its word, for
/// example `Serendipity` becomes `s/se/serendipity.md`. The filename itself is
/// left alone so existing wiki links keep resolving in Obsidian.
fn organize_dictionary(root: &Path) -> Result<usize, String> {
    if !root.is_dir() {
        return Err(format!("dictionary directory not found: {}", root.display()));
    }

    let mut files = Vec::new();
    collect_markdown_files(root, &mut files)?;
    files.sort();

    let mut moves = Vec::new();
    let mut targets = HashSet::new();

    for source in files {
        let text = fs::read_to_string(&source)
            .map_err(|error| format!("{}: {error}", source.display()))?;
        let entry = elosense::entry::parse_markdown(&text)
            .map_err(|error| format!("{}: {error}", source.display()))?;
        let file_name = source
            .file_name()
            .ok_or_else(|| format!("invalid file path: {}", source.display()))?;
        let target = root.join(nested_folder(&entry.word)).join(file_name);

        if target == source {
            continue;
        }
        if !targets.insert(target.clone()) {
            return Err(format!(
                "two entries would be moved to the same path: {}",
                target.display()
            ));
        }
        if target.exists() {
            return Err(format!("target already exists: {}", target.display()));
        }
        moves.push((source, target));
    }

    for (source, target) in &moves {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        fs::rename(source, target)
            .map_err(|error| format!("{} -> {}: {error}", source.display(), target.display()))?;
    }

    Ok(moves.len())
}

fn collect_markdown_files(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries = fs::read_dir(directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("{}: {error}", path.display()))?;

        if file_type.is_dir() {
            let hidden = path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with('.'));
            if !hidden {
                collect_markdown_files(&path, files)?;
            }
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

fn nested_folder(word: &str) -> PathBuf {
    let letters: String = word
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let mut characters = letters.chars();
    let first = characters.next().unwrap_or('_');

    let mut folder = PathBuf::from(first.to_string());
    if let Some(second) = characters.next() {
        folder.push(format!("{first}{second}"));
    }
    folder
}

fn print_search(response: &SearchResponse) {
    let mut previous_kind: Option<MatchKind> = None;

    for hit in &response.hits {
        if previous_kind != Some(hit.kind) {
            if previous_kind.is_some() {
                println!();
            }
            println!("{}:", kind_heading(hit.kind));
            previous_kind = Some(hit.kind);
        }

        println!(
            "  {} ({}) - E{} F{} R{}",
            hit.entry.word,
            hit.entry.part_of_speech,
            hit.entry.elegance,
            hit.entry.formality,
            hit.entry.rarity
        );
        println!("    {}", summarize(&hit.entry.definition, 160));
    }

    if !response.corrections.is_empty() {
        if !response.hits.is_empty() {
            println!();
        }
        let corrections = response
            .corrections
            .iter()
            .map(|correction| {
                format!(
                    "{} ({} edit{})",
                    correction.word,
                    correction.distance,
                    if correction.distance == 1 { "" } else { "s" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        println!("Did you mean: {corrections}");
    }

    if response.hits.is_empty() && response.corrections.is_empty() {
        println!("No matches.");
    }
}

fn print_entry(entry: &Entry) {
    println!("{} ({})", entry.word, entry.part_of_speech);
    println!(
        "Elegance {} | Formality {} | Rarity {}",
        entry.elegance, entry.formality, entry.rarity
    );
    println!();
    println!("Definition");
    println!("  {}", entry.definition);

    print_terms("Synonyms", &entry.synonyms);
    print_terms("Antonyms", &entry.antonyms);

    println!();
    println!("Examples");
    for (index, example) in entry.examples.iter().enumerate() {
        println!("  {}. {example}", index + 1);
    }

    if let Some(source) = &entry.source {
        println!();
        println!("Source");
        println!("  {source}");
    }
}

fn print_terms(label: &str, terms: &[String]) {
    if terms.is_empty() {
        return;
    }
    println!();
    println!("{label}");
    for term in terms {
        println!("  [[{term}]]");
    }
}

fn kind_heading(kind: MatchKind) -> &'static str {
    match kind {
        MatchKind::Exact => "Exact match",
        MatchKind::Synonym => "Synonym match",
        MatchKind::Antonym => "Antonym match",
        MatchKind::Prefix => "Word prefix",
        MatchKind::Fuzzy => "Fuzzy word match",
        MatchKind::Text => "Dictionary text",
    }
}

fn summarize(text: &str, max_chars: usize) -> String {
    let mut summary = String::new();
    let mut previous_was_space = false;
    let mut count = 0;
    let mut truncated = false;

    for character in text.chars() {
        if character.is_whitespace() {
            if !previous_was_space && !summary.is_empty() {
                summary.push(' ');
                count += 1;
            }
            previous_was_space = true;
        } else {
            if count == max_chars {
                truncated = true;
                break;
            }
            summary.push(character);
            count += 1;
            previous_was_space = false;
        }
    }

    if truncated {
        summary.push_str("...");
    }
    summary
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Index,
    Search,
    Suggest,
    Show,
    Stats,
    Lint,
    Organize,
    Help,
}

struct Options {
    command: Command,
    query: String,
    dictionary: PathBuf,
    database: PathBuf,
    limit: usize,
}

fn parse_args(args: Vec<String>) -> Result<Options, String> {
    if args.is_empty() {
        return Ok(Options {
            command: Command::Help,
            query: String::new(),
            dictionary: PathBuf::from(DEFAULT_DICTIONARY),
            database: PathBuf::from(DEFAULT_DATABASE),
            limit: DEFAULT_LIMIT,
        });
    }

    let mut command = None;
    let mut query = Vec::new();
    let mut dictionary = PathBuf::from(DEFAULT_DICTIONARY);
    let mut database = PathBuf::from(DEFAULT_DATABASE);
    let mut limit = DEFAULT_LIMIT;
    let mut index = 0;

    while index < args.len() {
        let argument = &args[index];

        match argument.as_str() {
            "--dict" => {
                index += 1;
                dictionary = PathBuf::from(
                    args.get(index)
                        .ok_or_else(|| "`--dict` requires a directory".to_owned())?,
                );
            }
            "--db" => {
                index += 1;
                database = PathBuf::from(
                    args.get(index)
                        .ok_or_else(|| "`--db` requires a file path".to_owned())?,
                );
            }
            "--limit" => {
                index += 1;
                let raw = args
                    .get(index)
                    .ok_or_else(|| "`--limit` requires a number".to_owned())?;
                limit = raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid limit `{raw}`"))?;
                if limit == 0 {
                    return Err("limit must be at least 1".to_owned());
                }
            }
            "-h" | "--help" => {
                return Ok(Options {
                    command: Command::Help,
                    query: String::new(),
                    dictionary,
                    database,
                    limit,
                });
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option `{value}`\n\n{USAGE}"));
            }
            value if command.is_none() => {
                command = Some(parse_command(value)?);
            }
            _ => query.push(argument.clone()),
        }

        index += 1;
    }

    let command = command.ok_or_else(|| format!("missing command\n\n{USAGE}"))?;
    let query = query.join(" ");

    match command {
        Command::Search | Command::Suggest | Command::Show if query.is_empty() => {
            return Err("this command requires a query".to_owned());
        }
        Command::Index
        | Command::Stats
        | Command::Lint
        | Command::Organize
        | Command::Help
            if !query.is_empty() =>
        {
            return Err("unexpected argument for this command".to_owned());
        }
        _ => {}
    }

    Ok(Options {
        command,
        query,
        dictionary,
        database,
        limit,
    })
}

fn parse_command(value: &str) -> Result<Command, String> {
    match value {
        "index" => Ok(Command::Index),
        "search" => Ok(Command::Search),
        "suggest" | "autocomplete" => Ok(Command::Suggest),
        "show" => Ok(Command::Show),
        "stats" => Ok(Command::Stats),
        "lint" => Ok(Command::Lint),
        "organize" => Ok(Command::Organize),
        "help" => Ok(Command::Help),
        _ => Err(format!("unknown command `{value}`\n\n{USAGE}")),
    }
}
