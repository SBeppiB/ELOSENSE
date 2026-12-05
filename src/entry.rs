//! Parsing and validation of dictionary entries.
//!
//! A dictionary entry is a Markdown document with simple YAML-like front
//! matter. Markdown remains the source of truth; this module never writes it.

use std::collections::{HashMap, HashSet};
use std::fmt;

const MIN_LEVEL: u8 = 1;
const MAX_LEVEL: u8 = 5;

/// A validated dictionary entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub word: String,
    pub part_of_speech: String,
    pub elegance: u8,
    pub formality: u8,
    pub rarity: u8,
    pub definition: String,
    pub synonyms: Vec<String>,
    pub antonyms: Vec<String>,
    pub examples: Vec<String>,
    pub source: Option<String>,
}

/// A human-readable parse or validation error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryError {
    message: String,
}

impl EntryError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for EntryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for EntryError {}

/// Parses one Markdown document into a validated [`Entry`].
///
/// Required front matter keys are `word`, `part_of_speech`, `elegance`,
/// `formality`, and `rarity`. The body must contain a non-empty `Definition`
/// section. `Examples` is optional and may contain up to three list items.
pub fn parse_markdown(source: &str) -> Result<Entry, EntryError> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let (front_matter, body) = split_front_matter(source)?;
    let sections = parse_sections(&body)?;

    let word = required(&front_matter, "word")?.to_owned();
    let part_of_speech = required(&front_matter, "part_of_speech")?.to_owned();

    if word.is_empty() {
        return Err(EntryError::new("front matter key `word` must not be empty"));
    }
    if part_of_speech.is_empty() {
        return Err(EntryError::new(
            "front matter key `part_of_speech` must not be empty",
        ));
    }

    let elegance = parse_level(&front_matter, "elegance")?;
    let formality = parse_level(&front_matter, "formality")?;
    let rarity = parse_level(&front_matter, "rarity")?;

    let definition = section_text(&sections, "definition")
        .ok_or_else(|| EntryError::new("missing required `## Definition` section"))?
        .to_owned();
    if definition.is_empty() {
        return Err(EntryError::new("`## Definition` must not be empty"));
    }

    let synonyms = parse_terms(section_text(&sections, "synonyms"));
    let antonyms = parse_terms(section_text(&sections, "antonyms"));
    let examples = parse_examples(section_text(&sections, "examples"))?;
    let source = section_text(&sections, "source")
        .map(str::to_owned)
        .filter(|text| !text.is_empty());

    Ok(Entry {
        word,
        part_of_speech,
        elegance,
        formality,
        rarity,
        definition,
        synonyms,
        antonyms,
        examples,
        source,
    })
}

/// Folds a word for deterministic, case-insensitive matching.
pub(crate) fn fold_word(word: &str) -> String {
    word.trim().to_lowercase()
}

fn split_front_matter(source: &str) -> Result<(HashMap<String, String>, String), EntryError> {
    let mut lines = source.lines();

    match lines.next().map(str::trim) {
        Some("---") => {}
        _ => {
            return Err(EntryError::new(
                "document must start with a `---` front matter block",
            ));
        }
    }

    let mut values = HashMap::new();
    let mut body = Vec::new();
    let mut closed = false;

    for line in lines {
        if closed {
            body.push(line);
            continue;
        }

        if line.trim() == "---" {
            closed = true;
            continue;
        }

        if line.trim().is_empty() {
            continue;
        }

        let Some((key, value)) = line.split_once(':') else {
            return Err(EntryError::new(format!(
                "invalid front matter line `{}`",
                line.trim()
            )));
        };
        let key = key.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(EntryError::new("front matter key must not be empty"));
        }

        let value = unquote(value.trim()).to_owned();
        if values.insert(key.clone(), value).is_some() {
            return Err(EntryError::new(format!(
                "duplicate front matter key `{key}`"
            )));
        }
    }

    if !closed {
        return Err(EntryError::new(
            "front matter block is missing its closing `---`",
        ));
    }

    Ok((values, body.join("\n")))
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn required<'a>(values: &'a HashMap<String, String>, key: &str) -> Result<&'a str, EntryError> {
    values
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| EntryError::new(format!("missing required front matter key `{key}`")))
}

fn parse_level(values: &HashMap<String, String>, key: &str) -> Result<u8, EntryError> {
    let raw = required(values, key)?;
    let level = raw.parse::<u8>().map_err(|_| {
        EntryError::new(format!(
            "front matter key `{key}` must be an integer from {MIN_LEVEL} to {MAX_LEVEL}"
        ))
    })?;

    if !(MIN_LEVEL..=MAX_LEVEL).contains(&level) {
        return Err(EntryError::new(format!(
            "front matter key `{key}` must be from {MIN_LEVEL} to {MAX_LEVEL}"
        )));
    }

    Ok(level)
}

fn parse_sections(body: &str) -> Result<HashMap<String, String>, EntryError> {
    let mut sections: HashMap<String, Vec<&str>> = HashMap::new();
    let mut current: Option<String> = None;

    for line in body.lines() {
        if let Some(title) = heading(line) {
            let name = title.to_ascii_lowercase();
            if sections.contains_key(&name) {
                return Err(EntryError::new(format!("duplicate `## {title}` section")));
            }
            sections.entry(name.clone()).or_default();
            current = Some(name);
        } else if let Some(name) = &current {
            sections.entry(name.clone()).or_default().push(line);
        }
    }

    Ok(sections
        .into_iter()
        .map(|(name, lines)| (name, lines.join("\n").trim().to_owned()))
        .collect())
}

fn heading(line: &str) -> Option<&str> {
    line.trim_start()
        .strip_prefix("## ")
        .map(str::trim)
        .filter(|title| !title.is_empty())
}

fn section_text<'a>(sections: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    sections.get(name).map(String::as_str)
}

fn parse_terms(section: Option<&str>) -> Vec<String> {
    let Some(section) = section else {
        return Vec::new();
    };

    let mut terms = Vec::new();
    let mut seen = HashSet::new();

    for line in section.lines() {
        let item = list_item(line).unwrap_or_else(|| line.trim());
        if item.is_empty() {
            continue;
        }

        let links = wiki_links(item);
        if links.is_empty() {
            add_term(item, &mut terms, &mut seen);
        } else {
            for link in links {
                add_term(&link, &mut terms, &mut seen);
            }
        }
    }

    terms
}

fn add_term(raw: &str, terms: &mut Vec<String>, seen: &mut HashSet<String>) {
    let term = raw
        .trim()
        .trim_matches(|character| matches!(character, '*' | '_' | '`'));

    if !term.is_empty() && seen.insert(fold_word(term)) {
        terms.push(term.to_owned());
    }
}

fn wiki_links(text: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut rest = text;

    while let Some(start) = rest.find("[[") {
        let after_start = &rest[start + 2..];
        let Some(end) = after_start.find("]]") else {
            break;
        };

        let target = after_start[..end]
            .split(['|', '#', '^'])
            .next()
            .unwrap_or("")
            .trim();
        if !target.is_empty() {
            links.push(target.to_owned());
        }
        rest = &after_start[end + 2..];
    }

    links
}

fn parse_examples(section: Option<&str>) -> Result<Vec<String>, EntryError> {
    let Some(section) = section else {
        return Ok(Vec::new());
    };

    let mut examples = Vec::new();
    for line in section.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Some(item) = list_item(line) else {
            return Err(EntryError::new(
                "examples must be a Markdown list with one example per item",
            ));
        };
        if !item.is_empty() {
            examples.push(item.to_owned());
        }
    }

    if examples.len() > 3 {
        return Err(EntryError::new(format!(
            "`## Examples` must contain at most three items, found {}",
            examples.len()
        )));
    }

    Ok(examples)
}

fn list_item(line: &str) -> Option<&str> {
    let text = line.trim();

    for marker in ["- ", "* ", "+ "] {
        if let Some(item) = text.strip_prefix(marker) {
            return Some(item.trim());
        }
    }

    let digit_count = text.chars().take_while(char::is_ascii_digit).count();
    if digit_count > 0 {
        let rest = &text[digit_count..];
        if let Some(item) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some(item.trim());
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_document() -> String {
        r#"---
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

1. A serendipity brought them together.
2. The discovery was pure serendipity.
3. She trusted serendipity over planning.

## Source

*The Three Princes of Serendip* — Horace Walpole, 1754
"#
        .to_owned()
    }

    #[test]
    fn parses_a_complete_entry() {
        let entry = parse_markdown(&valid_document()).unwrap();

        assert_eq!(entry.word, "Serendipity");
        assert_eq!(entry.part_of_speech, "noun");
        assert_eq!(entry.elegance, 4);
        assert_eq!(entry.formality, 3);
        assert_eq!(entry.rarity, 4);
        assert_eq!(entry.synonyms, ["Fortuity", "Chance", "Luck"]);
        assert_eq!(entry.antonyms, ["Misfortune"]);
        assert_eq!(entry.examples.len(), 3);
        assert!(entry.source.unwrap().contains("Horace Walpole"));
    }

    #[test]
    fn accepts_crlf_and_quoted_front_matter() {
        let document = valid_document()
            .replace('\n', "\r\n")
            .replace("word: Serendipity", "word: \"Serendipity\"");
        let entry = parse_markdown(&document).unwrap();

        assert_eq!(entry.word, "Serendipity");
        assert_eq!(
            entry.definition,
            "The occurrence of a fortunate discovery by chance."
        );
    }

    #[test]
    fn rejects_missing_metadata() {
        let document = valid_document().replace("elegance: 4\n", "");
        let error = parse_markdown(&document).unwrap_err();

        assert!(error.to_string().contains("elegance"));
    }

    #[test]
    fn rejects_out_of_range_levels() {
        let document = valid_document().replace("rarity: 4", "rarity: 9");
        let error = parse_markdown(&document).unwrap_err();

        assert!(error.to_string().contains("rarity"));
    }

    #[test]
    fn allows_up_to_three_examples() {
        let document = valid_document().replace("3. She trusted serendipity over planning.\n", "");
        let entry = parse_markdown(&document).unwrap();
        assert_eq!(entry.examples.len(), 2);

        let document = valid_document()
            .replace("1. A serendipity brought them together.\n", "")
            .replace("2. The discovery was pure serendipity.\n", "")
            .replace("3. She trusted serendipity over planning.\n", "");
        let entry = parse_markdown(&document).unwrap();
        assert!(entry.examples.is_empty());

        let document = valid_document().replace(
            "## Source",
            "4. A fourth example is not allowed.\n\n## Source",
        );
        let error = parse_markdown(&document).unwrap_err();
        assert!(error.to_string().contains("at most three"));
    }

    #[test]
    fn rejects_duplicate_sections() {
        let document = format!("{}\n## Definition\nAgain.\n", valid_document());
        let error = parse_markdown(&document).unwrap_err();

        assert!(error.to_string().contains("duplicate"));
    }

    #[test]
    fn folded_words_are_case_insensitive() {
        assert_eq!(fold_word("  Serendipity "), "serendipity");
        assert_eq!(fold_word("ÉLÉGANT"), "élégant");
    }
}
