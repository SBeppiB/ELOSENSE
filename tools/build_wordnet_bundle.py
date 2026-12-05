#!/usr/bin/env python3
"""Build the embedded WordNet bundle used by the desktop app.

This is a build-time helper. It converts WordNet 3.0 into a compact TSV that is
compiled into the Tauri executable with `include_str!`, so the shipped app needs
no Python, no WordNet files, and no network at runtime.

Run from the repository root:

    python tools/build_wordnet_bundle.py
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import import_wordnet as wordnet  # noqa: E402


def clean_field(value: str) -> str:
    return re.sub(r"[\t\r\n]+", " ", value).strip()


def join_values(values) -> str:
    return "|".join(clean_field(value).replace("|", "/") for value in values if value)


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    wordnet_dir = root / "tools" / "wordnet" / "wordnet"
    output = root / "src-tauri" / "data" / "wordnet.tsv"

    if not wordnet_dir.is_dir():
        print(f"WordNet directory not found: {wordnet_dir}", file=sys.stderr)
        return 2

    synsets = wordnet.read_synsets(wordnet_dir)
    index = wordnet.read_index(wordnet_dir)
    sense_counts, pos_counts = wordnet.read_counts(wordnet_dir)

    best = {}
    for pos, entries in index.items():
        for lemma, (entry_pos, offsets) in entries.items():
            if not wordnet.good_lemma(lemma):
                continue
            word = wordnet.clean_lemma(lemma)
            folded = word.lower()
            if folded in wordnet.STOPWORDS:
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

    output.parent.mkdir(parents=True, exist_ok=True)
    written = 0
    with output.open("w", encoding="utf-8", newline="\n") as handle:
        for rank, (count, word, pos, offset, lemma) in enumerate(ordered):
            synset = synsets.get((pos, offset))
            if synset is None:
                continue
            definition, examples = wordnet.parse_gloss(synset["gloss"])
            if not definition:
                continue

            synonyms = []
            for candidate in synset["lemmas"]:
                term = wordnet.clean_lemma(candidate)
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
                term = wordnet.clean_lemma(target_synset["lemmas"][0])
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

            fields = [
                str(rank),
                clean_field(word),
                wordnet.POS_NAMES[pos],
                clean_field(definition),
                join_values(synonyms),
                join_values(antonyms),
                join_values(examples[:3]),
                str(rarity),
            ]
            if any("\t" in field for field in fields):
                raise SystemExit(f"tab escaped sanitizing for {word}")
            handle.write("\t".join(fields) + "\n")
            written += 1

    size = output.stat().st_size
    print(f"Wrote {written} words to {output} ({size:,} bytes).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
