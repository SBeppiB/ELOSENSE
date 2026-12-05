# How to add a word

Every entry is one Markdown file. You do not need a database or an account.

## Fastest way: let the app fill it in

You do not have to type entries yourself. Open Elosense and click **Add words**
in the left rail, or go to **Settings → Add words**. Choose how many words to
import and click **Import words**. The app pulls them from the built-in WordNet
dictionary, writes the Markdown files, and reindexes automatically. Existing
words are never overwritten, so click it again whenever you want more.

## Writing a word by hand

1. In Obsidian, open the `dictionary` vault.
2. Create a new note and paste the template from `.obsidian/templates/word.md`
   (or use the Templates command).
3. Fill in the front matter and the sections.
4. Keep at most three examples.
5. In Elosense, press **Reindex**. The word is searchable immediately after.

Minimum shape:

```markdown
---
word: Petrichor
part_of_speech: noun
elegance: 4
formality: 3
rarity: 4
---

# Petrichor

## Definition

The pleasant, earthy smell that follows rain on dry ground.

## Synonyms

- [[Aroma]]
- [[Scent]]

## Antonyms

- [[Stench]]

## Examples

1. The first rain released a deep petrichor from the earth.
2. Petrichor drifted through the open window.
3. The garden smelled of petrichor after the storm.

## Source

*Nature* — Bear and Thomas, 1964
```

Rules the index checks:

- `word`, `part_of_speech`, `elegance`, `formality`, and `rarity` are required.
- The three rating values must be whole numbers from 1 to 5.
- `## Definition` must not be empty.
- `## Examples` is optional and may contain up to three list items.
- Synonyms and antonyms are optional, but wiki links like `[[Serendipity]]`
  become clickable in Obsidian when that entry exists.
- Any other `.md` file inside `dictionary/` is treated as an entry, so keep
  notes and templates in a hidden folder such as `.obsidian/`.

After adding several files, you can re-sort them into nested folders:

```sh
cargo run --release -- organize --dict dictionary
```
