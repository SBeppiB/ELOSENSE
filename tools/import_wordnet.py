#!/usr/bin/env python3
"""Import WordNet 3.0 into ELOSENSE Markdown entries.

This is a build-time tool, not part of the desktop app. It reads the local
WordNet database and writes one Markdown file per word. The app itself never
needs Python or network access.

Example:

    python tools/import_wordnet.py --limit 1000

Download the data once if `tools/wordnet/wordnet` is missing:

    https://raw.githubusercontent.com/nltk/nltk_data/gh-pages/packages/corpora/wordnet.zip

WordNet 3.0 is Copyright 2006 by Princeton University and is used under its
permissive license; see tools/wordnet/wordnet/LICENSE.
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

POS_FILES = {
    "noun": "n",
    "verb": "v",
    "adj": "a",
    "adv": "r",
}

POS_NAMES = {
    "n": "noun",
    "v": "verb",
    "a": "adjective",
    "s": "adjective",
    "r": "adverb",
}

STOPWORDS = {
    "a",
    "an",
    "and",
    "are",
    "as",
    "at",
    "be",
    "been",
    "being",
    "but",
    "by",
    "can",
    "could",
    "did",
    "do",
    "does",
    "for",
    "from",
    "had",
    "has",
    "have",
    "he",
    "her",
    "here",
    "his",
    "how",
    "i",
    "if",
    "in",
    "is",
    "it",
    "its",
    "may",
    "me",
    "might",
    "must",
    "my",
    "no",
    "not",
    "of",
    "on",
    "or",
    "our",
    "shall",
    "she",
    "should",
    "so",
    "than",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "this",
    "those",
    "to",
    "us",
    "was",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "who",
    "whom",
    "why",
    "will",
    "with",
    "would",
    "you",
    "your",
}


def read_synsets(wordnet_dir: Path):
    synsets = {}
    for filename, pos in POS_FILES.items():
        path = wordnet_dir / f"data.{filename}"
        if not path.exists():
            raise SystemExit(f"missing WordNet data file: {path}")
        with path.open(encoding="utf-8", errors="replace") as handle:
            for line in handle:
                if not line or not line[0].isdigit():
                    continue
                left, _, gloss = line.partition("|")
                fields = left.split()
                if len(fields) < 4:
                    continue
                offset = fields[0]
                ss_type = fields[2]
                word_count = int(fields[3], 16)
                cursor = 4
                lemmas = []
                for _ in range(word_count):
                    if cursor + 1 >= len(fields):
                        break
                    lemmas.append(fields[cursor])
                    cursor += 2
                if cursor >= len(fields):
                    continue
                pointer_count = int(fields[cursor])
                cursor += 1
                pointers = []
                for _ in range(pointer_count):
                    if cursor + 3 >= len(fields):
                        break
                    pointers.append(
                        (fields[cursor], fields[cursor + 1], fields[cursor + 2])
                    )
                    cursor += 4
                synsets[(ss_type, offset)] = {
                    "lemmas": lemmas,
                    "pointers": pointers,
                    "gloss": gloss.strip(),
                    "pos": pos,
                }
    return synsets


def read_index(wordnet_dir: Path):
    index = {}
    for filename, pos in POS_FILES.items():
        path = wordnet_dir / f"index.{filename}"
        if not path.exists():
            raise SystemExit(f"missing WordNet index file: {path}")
        entries = {}
        with path.open(encoding="utf-8", errors="replace") as handle:
            for line in handle:
                if not line or line.startswith("  "):
                    continue
                fields = line.split()
                if len(fields) < 6:
                    continue
                lemma = fields[0]
                try:
                    synset_count = int(fields[2])
                    pointer_count = int(fields[3])
                except ValueError:
                    continue
                first_offset = 6 + pointer_count
                offsets = fields[first_offset : first_offset + synset_count]
                if offsets:
                    entries[lemma] = (pos, offsets)
        index[pos] = entries
    return index


def read_counts(wordnet_dir: Path):
    path = wordnet_dir / "index.sense"
    sense_counts = {}
    pos_counts = {}
    if not path.exists():
        return sense_counts, pos_counts

    pos_from_type = {"1": "n", "2": "v", "3": "a", "4": "r", "5": "s"}
    with path.open(encoding="utf-8", errors="replace") as handle:
        for line in handle:
            fields = line.split()
            if len(fields) < 4:
                continue
            sense_key, offset = fields[0], fields[1]
            try:
                count = int(fields[3])
            except ValueError:
                continue
            lemma, _, rest = sense_key.partition("%")
            ss_type = rest.split(":", 1)[0]
            pos = pos_from_type.get(ss_type)
            if pos is None:
                continue
            sense_counts[(lemma, pos, offset)] = count
            pos_counts[(lemma, pos)] = pos_counts.get((lemma, pos), 0) + count
    return sense_counts, pos_counts


def parse_gloss(gloss: str):
    quote = gloss.find('"')
    if quote == -1:
        definition = gloss
        examples = []
    else:
        definition = gloss[:quote].rstrip(" ;")
        examples = re.findall(r'"([^"]+)"', gloss[quote:])

    definition = re.sub(r"\s+", " ", definition).strip()
    cleaned = []
    for example in examples:
        example = re.sub(r"\s+", " ", example).strip().rstrip(";")
        if example:
            cleaned.append(example)
    return definition, cleaned[:3]


def clean_lemma(lemma: str) -> str:
    return lemma.replace("_", " ").strip()


def good_lemma(lemma: str) -> bool:
    if len(re.sub(r"[^A-Za-z]", "", lemma)) < 2:
        return False
    if any(character.isdigit() for character in lemma):
        return False
    return not any(character in lemma for character in "[]{}|:\n\r")


def existing_words(dictionary: Path):
    words = set()
    for path in dictionary.rglob("*.md"):
        if any(part.startswith(".") for part in path.relative_to(dictionary).parts):
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        match = re.search(r"(?m)^word:\s*(.+?)\s*$", text)
        if match:
            words.add(match.group(1).strip().strip("\"'").lower())
    return words


def slug_for(word: str, offset: str) -> str:
    slug = re.sub(r"[^a-z0-9]+", "-", word.lower()).strip("-")
    return slug or f"word-{offset}"


def render_entry(
    word: str,
    pos_name: str,
    rarity: int,
    offset: str,
    definition: str,
    synonyms,
    antonyms,
    examples,
):
    lines = [
        "---",
        f"word: {word}",
        f"part_of_speech: {pos_name}",
        "elegance: 3",
        "formality: 3",
        f"rarity: {rarity}",
        f"wordnet_synset: {offset}",
        "---",
        "",
        f"# {word}",
        "",
        "## Definition",
        "",
        definition,
    ]

    if synonyms:
        lines.extend(["", "## Synonyms", ""])
        lines.extend(f"- [[{term}]]" for term in synonyms)
    if antonyms:
        lines.extend(["", "## Antonyms", ""])
        lines.extend(f"- [[{term}]]" for term in antonyms)
    if examples:
        lines.extend(["", "## Examples", ""])
        lines.extend(f"{index}. {example}" for index, example in enumerate(examples, 1))

    lines.extend(
        [
            "",
            "## Source",
            "",
            f"*WordNet 3.0* — Princeton University, synset {offset}",
            "",
        ]
    )
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dictionary", type=Path, default=Path("dictionary"))
    parser.add_argument(
        "--wordnet", type=Path, default=Path("tools/wordnet/wordnet")
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=1000,
        help="number of most common words to import (default: 1000; 0 means all)",
    )
    parser.add_argument(
        "--dry-run", action="store_true", help="report the selection without writing"
    )
    args = parser.parse_args()

    if not args.dictionary.is_dir():
        print(f"dictionary directory not found: {args.dictionary}", file=sys.stderr)
        return 2
    if not args.wordnet.is_dir():
        print(f"WordNet directory not found: {args.wordnet}", file=sys.stderr)
        print(
            "Download wordnet.zip from the URL in this script and extract it there.",
            file=sys.stderr,
        )
        return 2

    synsets = read_synsets(args.wordnet)
    index = read_index(args.wordnet)
    sense_counts, pos_counts = read_counts(args.wordnet)
    already = existing_words(args.dictionary)

    best = {}
    for pos, entries in index.items():
        for lemma, (entry_pos, offsets) in entries.items():
            if not good_lemma(lemma):
                continue
            word = clean_lemma(lemma)
            folded = word.lower()
            if folded in already or folded in STOPWORDS:
                continue
            offset = max(
                offsets,
                key=lambda candidate: sense_counts.get((lemma, entry_pos, candidate), 0),
            )
            candidate = (
                pos_counts.get((lemma, entry_pos), 0),
                word,
                entry_pos,
                offset,
                lemma,
            )
            previous = best.get(folded)
            if previous is None or candidate[0] > previous[0]:
                best[folded] = candidate

    ordered = sorted(best.values(), key=lambda item: (-item[0], item[1]))
    if args.limit > 0:
        ordered = ordered[: args.limit]

    written = 0
    skipped = 0
    for count, word, pos, offset, lemma in ordered:
        synset = synsets.get((pos, offset))
        if synset is None:
            skipped += 1
            continue
        definition, examples = parse_gloss(synset["gloss"])
        if not definition:
            skipped += 1
            continue

        synonyms = []
        for candidate in synset["lemmas"]:
            term = clean_lemma(candidate)
            if term.lower() != word.lower() and term not in synonyms:
                synonyms.append(term)
        synonyms = synonyms[:6]

        antonyms = []
        for symbol, target, target_pos in synset["pointers"]:
            if symbol != "!":
                continue
            target_synset = synsets.get((target_pos, target))
            if not target_synset or not target_synset["lemmas"]:
                continue
            term = clean_lemma(target_synset["lemmas"][0])
            if term.lower() != word.lower() and term not in antonyms:
                antonyms.append(term)
        antonyms = antonyms[:4]

        if count >= 1000:
            rarity = 1
        elif count >= 100:
            rarity = 2
        elif count >= 10:
            rarity = 3
        elif count >= 1:
            rarity = 4
        else:
            rarity = 5

        if args.dry_run:
            if written < 10:
                print(f"{word} ({POS_NAMES[pos]}): {definition[:80]}")
            written += 1
            continue

        letters = [character.lower() for character in word if character.isalnum()]
        if not letters:
            skipped += 1
            continue
        first = letters[0]
        folder = args.dictionary / first
        if len(letters) >= 2:
            folder = folder / "".join(letters[:2])
        folder.mkdir(parents=True, exist_ok=True)
        target = folder / f"{slug_for(word, offset)}.md"
        if target.exists():
            target = folder / f"{slug_for(word, offset)}-{offset}.md"
        if target.exists():
            skipped += 1
            continue

        target.write_text(
            render_entry(
                word,
                POS_NAMES[pos],
                rarity,
                offset,
                definition,
                synonyms,
                antonyms,
                examples,
            ),
            encoding="utf-8",
            newline="\n",
        )
        written += 1

    action = "Would import" if args.dry_run else "Imported"
    print(f"{action} {written} words; skipped {skipped}.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
