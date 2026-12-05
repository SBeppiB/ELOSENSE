declare global {
  interface Window {
    __TAURI__: {
      core: {
        invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
      };
    };
  }
}

type MatchKind =
  | "exact"
  | "synonym"
  | "antonym"
  | "prefix"
  | "fuzzy"
  | "definition";

interface Entry {
  word: string;
  partOfSpeech: string;
  elegance: number;
  formality: number;
  rarity: number;
  definition: string;
  synonyms: string[];
  antonyms: string[];
  examples: string[];
  source: string | null;
}

interface Hit {
  entry: Entry;
  kind: MatchKind;
}

interface Correction {
  word: string;
  distance: number;
}

interface SearchResponse {
  hits: Hit[];
  corrections: Correction[];
}

interface Stats {
  entries: number;
  synonyms: number;
  antonyms: number;
}

interface IndexSummary {
  added: number;
  updated: number;
  unchanged: number;
  removed: number;
  entries: number;
  durationMs: number;
}

interface ImportSummary {
  imported: number;
  skipped: number;
  entries: number;
  durationMs: number;
}

interface Status {
  stats: Stats;
  dictionaryPath: string;
  databasePath: string;
  databaseBytes: number;
  dictionaryExists: boolean;
  lastIndex: IndexSummary | null;
}

interface StoredIndex extends IndexSummary {
  at: string;
}

interface Settings {
  limit: number;
  openExact: boolean;
  showKind: boolean;
}

type View =
  | { kind: "home" }
  | { kind: "results"; query: string; response: SearchResponse }
  | { kind: "entry"; entry: Entry };

const SETTINGS_KEY = "elosense.settings.v1";
const LAST_INDEX_KEY = "elosense.lastIndex.v1";
const DEFAULT_SETTINGS: Settings = {
  limit: 10,
  openExact: true,
  showKind: true,
};
const RESULT_LIMITS = [5, 10, 20, 50];
const SUGGESTION_LIMIT = 8;

const invoke = <T>(command: string, args?: Record<string, unknown>): Promise<T> =>
  window.__TAURI__.core.invoke<T>(command, args);

function element<T extends HTMLElement>(selector: string): T {
  const found = document.querySelector<T>(selector);
  if (!found) {
    throw new Error(`Missing element: ${selector}`);
  }
  return found;
}

function escapeHtml(value: string): string {
  let output = "";
  for (const character of value) {
    switch (character) {
      case "&":
        output += "&amp;";
        break;
      case "<":
        output += "&lt;";
        break;
      case ">":
        output += "&gt;";
        break;
      case '"':
        output += "&quot;";
        break;
      case "'":
        output += "&#39;";
        break;
      default:
        output += character;
    }
  }
  return output;
}

function clampLimit(value: number): number {
  return RESULT_LIMITS.includes(value) ? value : DEFAULT_SETTINGS.limit;
}

function loadSettings(): Settings {
  try {
    const raw = window.localStorage.getItem(SETTINGS_KEY);
    if (!raw) {
      return { ...DEFAULT_SETTINGS };
    }
    const parsed = JSON.parse(raw) as Partial<Settings>;
    return {
      limit: clampLimit(Number(parsed.limit ?? DEFAULT_SETTINGS.limit)),
      openExact: parsed.openExact !== false,
      showKind: parsed.showKind !== false,
    };
  } catch {
    return { ...DEFAULT_SETTINGS };
  }
}

function saveSettings(): void {
  try {
    window.localStorage.setItem(SETTINGS_KEY, JSON.stringify(settings));
  } catch {
    // Settings are a convenience; losing them must not break the interface.
  }
}

function loadLastIndex(): StoredIndex | null {
  try {
    const raw = window.localStorage.getItem(LAST_INDEX_KEY);
    if (!raw) {
      return null;
    }
    const parsed = JSON.parse(raw) as Partial<StoredIndex>;
    if (typeof parsed.entries !== "number" || typeof parsed.durationMs !== "number") {
      return null;
    }
    return {
      added: Number(parsed.added ?? 0),
      updated: Number(parsed.updated ?? 0),
      unchanged: Number(parsed.unchanged ?? 0),
      removed: Number(parsed.removed ?? 0),
      entries: parsed.entries,
      durationMs: parsed.durationMs,
      at: typeof parsed.at === "string" ? parsed.at : "",
    };
  } catch {
    return null;
  }
}

let settings = loadSettings();
let status: Status | null = null;
let storedIndex = loadLastIndex();
let suggestions: string[] = [];
let activeSuggestion = -1;
let indexing = false;
let importing = false;
let history: View[] = [];
let currentView: View = { kind: "home" };
let searchSerial = 0;
let suggestionSerial = 0;
let suggestionTimer: number | undefined;
let toastTimer: number | undefined;
let lastQuery = "";
const suggestionCache = new Map<string, string[]>();

const searchInput = element<HTMLInputElement>("#search");
const suggestionPanel = element<HTMLDivElement>("#suggestions");
const viewRoot = element<HTMLElement>("#view");
const modal = element<HTMLDivElement>("#settings-modal");
const toastElement = element<HTMLDivElement>("#toast");
const limitSelect = element<HTMLSelectElement>("#setting-limit");
const exactCheckbox = element<HTMLInputElement>("#setting-exact");
const kindCheckbox = element<HTMLInputElement>("#setting-kind");
const importLimitInput = element<HTMLInputElement>("#import-limit");

function formatDuration(milliseconds: number): string {
  if (milliseconds < 1000) {
    return `${Math.max(1, Math.round(milliseconds))} ms`;
  }
  return `${(milliseconds / 1000).toFixed(1)} s`;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KiB`;
  }
  if (bytes < 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
  }
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GiB`;
}

function showToast(message: string, tone: "info" | "error" = "info"): void {
  window.clearTimeout(toastTimer);
  toastElement.textContent = message;
  toastElement.dataset.tone = tone;
  toastElement.hidden = false;
  toastTimer = window.setTimeout(() => {
    toastElement.hidden = true;
  }, tone === "error" ? 6000 : 3800);
}

function setText(id: string, value: string): void {
  const target = document.getElementById(id);
  if (target) {
    target.textContent = value;
  }
}

function levelPips(value: number, label: string): string {
  let pips = "";
  for (let index = 1; index <= 5; index += 1) {
    pips += `<span class="pip${index <= value ? " pip-on" : ""}"></span>`;
  }
  return `<span class="level" title="${escapeHtml(label)} ${value} of 5">
    <span class="level-label">${escapeHtml(label)}</span>
    <span class="level-pips" aria-hidden="true">${pips}</span>
    <span class="level-value">${value}</span>
  </span>`;
}

function levelsMarkup(entry: Entry): string {
  return `<div class="levels" aria-label="Register">
    ${levelPips(entry.elegance, "Elegance")}
    ${levelPips(entry.formality, "Formality")}
    ${levelPips(entry.rarity, "Rarity")}
  </div>`;
}

function relationsMarkup(
  title: string,
  terms: string[],
  className: string,
): string {
  const body =
    terms.length === 0
      ? `<span class="relation-empty">None recorded</span>`
      : `<div class="chips">${terms
          .map(
            (term) =>
              `<button class="chip chip-${className}" type="button" data-word="${escapeHtml(term)}" title="Open ${escapeHtml(term)}">${escapeHtml(term)}</button>`,
          )
          .join("")}</div>`;

  return `<div class="relation-group">
    <h2 class="relation-title">${escapeHtml(title)}</h2>
    ${body}
  </div>`;
}

function sourceMarkup(source: string): string {
  const escaped = escapeHtml(source);
  return escaped.replace(/\*([^*]+)\*/g, "<em>$1</em>");
}

function hitMarkup(hit: Hit): string {
  const badge = settings.showKind
    ? `<span class="hit-kind" data-kind="${hit.kind}">${hit.kind}</span>`
    : "";
  return `<li>
    <button class="hit" type="button" data-word="${escapeHtml(hit.entry.word)}">
      <span class="hit-head">
        <span class="hit-word">${escapeHtml(hit.entry.word)}</span>
        <span class="hit-tags">${badge}<span class="hit-pos">${escapeHtml(hit.entry.partOfSpeech)}</span></span>
      </span>
      <span class="hit-definition">${escapeHtml(hit.entry.definition)}</span>
    </button>
  </li>`;
}

function backMarkup(): string {
  return history.length > 0
    ? `<button class="back-button" type="button" data-back>← Back</button>`
    : "";
}

function renderHome(): string {
  const entries = status?.stats.entries ?? 0;
  const emptyNotice =
    status && status.stats.entries === 0
      ? `<div class="notice">
          <div>
            <strong>The index is empty.</strong>
            <span>Index the Markdown dictionary to begin searching.</span>
          </div>
          <button class="button button-primary" type="button" data-index ${indexing ? "disabled" : ""}>
            ${indexing ? "Indexing…" : "Build index"}
          </button>
        </div>`
      : "";
  const missingNotice =
    status && !status.dictionaryExists
      ? `<div class="notice notice-error">
          <div>
            <strong>Dictionary folder not found.</strong>
            <span>${escapeHtml(status.dictionaryPath)}</span>
          </div>
        </div>`
      : "";
  const statsMarkup = status
    ? `<div class="home-stats">
        <div class="stat-card"><span class="stat-value">${entries.toLocaleString()}</span><span class="stat-label">entries</span></div>
        <div class="stat-card"><span class="stat-value">${status.stats.synonyms.toLocaleString()}</span><span class="stat-label">synonyms</span></div>
        <div class="stat-card"><span class="stat-value">${status.stats.antonyms.toLocaleString()}</span><span class="stat-label">antonyms</span></div>
        <div class="stat-card"><span class="stat-value">${formatBytes(status.databaseBytes)}</span><span class="stat-label">index size</span></div>
      </div>`
    : "";

  return `<section class="home">
    <p class="eyebrow">Local reference · offline by design</p>
    <h1 class="hero">A dictionary<br /><em>without a cloud.</em></h1>
    <p class="lede">Search exact words, definitions, synonyms, antonyms and examples across a Markdown lexicon that lives entirely on this machine.</p>
    <div class="hint-grid">
      <span class="hint"><kbd>/</kbd> focus search</span>
      <span class="hint"><kbd>↑</kbd><kbd>↓</kbd> suggestions</span>
      <span class="hint"><kbd>Enter</kbd> open entry</span>
      <span class="hint"><kbd>Esc</kbd> dismiss</span>
    </div>
    ${emptyNotice}
    ${missingNotice}
    ${statsMarkup}
  </section>`;
}

function renderResults(query: string, response: SearchResponse): string {
  const corrections = response.corrections.length
    ? `<div class="corrections"><span class="corrections-label">Did you mean</span>${response.corrections
        .map(
          (correction) =>
            `<button class="correction" type="button" data-query="${escapeHtml(correction.word)}">${escapeHtml(correction.word)}</button>`,
        )
        .join("")}</div>`
    : "";

  const body = response.hits.length
    ? `<ol class="hits">${response.hits.map(hitMarkup).join("")}</ol>`
    : `<div class="empty-results">
        <p>No entries matched <strong>${escapeHtml(query)}</strong>.</p>
        <p class="muted">Try another spelling, a broader word, or a phrase from a definition.</p>
      </div>`;

  return `<section class="results">
    <div class="view-head">
      ${backMarkup()}
      <p class="eyebrow">Search results</p>
      <h1 class="results-title">“${escapeHtml(query)}”</h1>
      <p class="results-meta">${response.hits.length} ${response.hits.length === 1 ? "entry" : "entries"}${response.hits.length ? " · strongest matches first" : ""}</p>
    </div>
    ${corrections}
    ${body}
  </section>`;
}

function renderEntry(entry: Entry): string {
  const examples = entry.examples
    .map((example) => `<li>${escapeHtml(example)}</li>`)
    .join("");
  const examplesSection = entry.examples.length
    ? `<section class="examples">
      <h2 class="section-label">Examples</h2>
      <ol>${examples}</ol>
    </section>`
    : "";
  const source = entry.source
    ? `<section class="source">
        <h2 class="relation-title">Source</h2>
        <p>${sourceMarkup(entry.source)}</p>
      </section>`
    : "";

  return `<article class="entry">
    <div class="view-head entry-head">
      ${backMarkup()}
      <p class="eyebrow">${escapeHtml(entry.partOfSpeech)}</p>
      <h1 class="entry-word">${escapeHtml(entry.word)}</h1>
      ${levelsMarkup(entry)}
    </div>
    <section class="definition">
      <h2 class="section-label">Definition</h2>
      <p class="prose">${escapeHtml(entry.definition)}</p>
    </section>
    <section class="relations">
      ${relationsMarkup("Synonyms", entry.synonyms, "synonym")}
      ${relationsMarkup("Antonyms", entry.antonyms, "antonym")}
    </section>
    ${examplesSection}
    ${source}
  </article>`;
}

function renderView(): void {
  switch (currentView.kind) {
    case "home":
      viewRoot.innerHTML = renderHome();
      break;
    case "results":
      viewRoot.innerHTML = renderResults(
        currentView.query,
        currentView.response,
      );
      break;
    case "entry":
      viewRoot.innerHTML = renderEntry(currentView.entry);
      break;
  }
  viewRoot.scrollTop = 0;
}

function navigate(view: View): void {
  history.push(currentView);
  if (history.length > 40) {
    history.shift();
  }
  currentView = view;
  renderView();
}

function goBack(): void {
  const previous = history.pop();
  currentView = previous ?? { kind: "home" };
  renderView();
}

function renderStatus(): void {
  const entries = status?.stats.entries ?? 0;
  const countLabel = `${entries.toLocaleString()} ${entries === 1 ? "entry" : "entries"}`;
  setText("rail-entries", countLabel);

  const railStatus = document.getElementById("rail-status");
  if (railStatus) {
    if (indexing) {
      railStatus.textContent = "Indexing…";
      railStatus.dataset.state = "busy";
    } else if (!status) {
      railStatus.textContent = "Index unavailable";
      railStatus.dataset.state = "error";
    } else if (!status.dictionaryExists) {
      railStatus.textContent = "Dictionary missing";
      railStatus.dataset.state = "error";
    } else if (status.stats.entries === 0) {
      railStatus.textContent = "Index empty";
      railStatus.dataset.state = "idle";
    } else {
      railStatus.textContent = "Index ready";
      railStatus.dataset.state = "ready";
    }
  }

  const summary =
    status?.lastIndex ??
    (storedIndex
      ? storedIndex
      : null);

  if (status) {
    setText("stat-entries", status.stats.entries.toLocaleString());
    setText("stat-synonyms", status.stats.synonyms.toLocaleString());
    setText("stat-antonyms", status.stats.antonyms.toLocaleString());
    setText("stat-size", formatBytes(status.databaseBytes));
    setText("stat-dictionary", status.dictionaryPath);
    setText("stat-database", status.databasePath);
  }

  if (summary) {
    setText(
      "stat-last-index",
      `${summary.added} added · ${summary.updated} updated · ${summary.removed} removed · ${summary.unchanged} unchanged — ${formatDuration(summary.durationMs)}`,
    );
  } else {
    setText("stat-last-index", "No indexing run recorded yet.");
  }

  const busy = indexing || importing;
  const indexButtons = document.querySelectorAll<HTMLButtonElement>("[data-index]");
  indexButtons.forEach((button) => {
    button.disabled = busy;
    if (button.classList.contains("button-primary")) {
      button.textContent = indexing ? "Indexing…" : "Index dictionary";
    }
  });

  const importButtons = document.querySelectorAll<HTMLButtonElement>("[data-import]");
  importButtons.forEach((button) => {
    button.disabled = busy;
    if (button.classList.contains("button-primary")) {
      button.textContent = importing ? "Importing…" : "Import words";
    }
  });
  importLimitInput.disabled = busy;
}

async function refreshStatus(): Promise<void> {
  try {
    status = await invoke<Status>("status");
  } catch {
    status = null;
  }
  renderStatus();
}

function hideSuggestions(): void {
  window.clearTimeout(suggestionTimer);
  suggestionSerial += 1;
  suggestionPanel.hidden = true;
  suggestionPanel.innerHTML = "";
  suggestions = [];
  activeSuggestion = -1;
  searchInput.setAttribute("aria-expanded", "false");
  searchInput.removeAttribute("aria-activedescendant");
}

function highlightMatch(word: string, query: string): string {
  const foldedWord = word.toLowerCase();
  const foldedQuery = query.toLowerCase();
  if (foldedQuery.length > 0 && foldedWord.startsWith(foldedQuery)) {
    const head = word.slice(0, Math.min(foldedQuery.length, word.length));
    return `<span class="match">${escapeHtml(head)}</span>${escapeHtml(word.slice(head.length))}`;
  }
  return escapeHtml(word);
}

function showSuggestions(words: string[], query: string): void {
  if (searchInput.value.trim() !== query) {
    return;
  }
  if (words.length === 0) {
    hideSuggestions();
    return;
  }

  suggestions = words;
  activeSuggestion = -1;
  suggestionPanel.innerHTML = words
    .map(
      (word, index) =>
        `<button class="suggestion" type="button" role="option" id="suggestion-${index}" data-suggestion="${index}" aria-selected="false">
          <span class="suggestion-word">${highlightMatch(word, query)}</span>
          <span class="suggestion-arrow" aria-hidden="true">↵</span>
        </button>`,
    )
    .join("");
  suggestionPanel.hidden = false;
  searchInput.setAttribute("aria-expanded", "true");
  searchInput.removeAttribute("aria-activedescendant");
}

function setActiveSuggestion(index: number): void {
  if (suggestions.length === 0) {
    return;
  }
  activeSuggestion = (index + suggestions.length) % suggestions.length;
  const rows = suggestionPanel.querySelectorAll<HTMLElement>(".suggestion");
  rows.forEach((row, rowIndex) => {
    const active = rowIndex === activeSuggestion;
    row.classList.toggle("is-active", active);
    row.setAttribute("aria-selected", active ? "true" : "false");
    if (active) {
      row.scrollIntoView({ block: "nearest" });
      searchInput.setAttribute("aria-activedescendant", row.id);
    }
  });
}

async function requestSuggestions(query: string): Promise<void> {
  const serial = ++suggestionSerial;
  const cacheKey = query.toLowerCase();
  const cached = suggestionCache.get(cacheKey);
  if (cached) {
    showSuggestions(cached, query);
    return;
  }

  try {
    const words = await invoke<string[]>("autocomplete", {
      prefix: query,
      limit: SUGGESTION_LIMIT,
    });
    if (serial !== suggestionSerial) {
      return;
    }
    if (suggestionCache.size >= 256) {
      suggestionCache.clear();
    }
    suggestionCache.set(cacheKey, words);
    showSuggestions(words, query);
  } catch {
    if (serial === suggestionSerial) {
      hideSuggestions();
    }
  }
}

async function runSearch(query: string): Promise<void> {
  const trimmed = query.trim();
  if (trimmed.length === 0) {
    return;
  }

  hideSuggestions();
  lastQuery = trimmed;
  searchInput.value = trimmed;
  const serial = ++searchSerial;
  searchInput.setAttribute("aria-busy", "true");

  try {
    const response = await invoke<SearchResponse>("search", {
      query: trimmed,
      limit: settings.limit,
    });
    if (serial !== searchSerial) {
      return;
    }

    const results: View = { kind: "results", query: trimmed, response };
    const first = response.hits[0];
    if (settings.openExact && first && first.kind === "exact") {
      navigate(results);
      navigate({ kind: "entry", entry: first.entry });
    } else {
      navigate(results);
    }
  } catch (error) {
    if (serial === searchSerial) {
      showToast(`Search failed: ${String(error)}`, "error");
    }
  } finally {
    if (serial === searchSerial) {
      searchInput.removeAttribute("aria-busy");
    }
  }
}

async function openWord(word: string): Promise<void> {
  try {
    const entry = await invoke<Entry | null>("lookup", { word });
    if (entry) {
      hideSuggestions();
      navigate({ kind: "entry", entry });
      return;
    }
    await runSearch(word);
  } catch (error) {
    showToast(`Could not open “${word}”: ${String(error)}`, "error");
  }
}

async function runImport(): Promise<void> {
  if (importing || indexing) {
    return;
  }

  const limit = Math.max(
    100,
    Math.min(10000, Number(importLimitInput.value) || 1000),
  );
  importing = true;
  renderStatus();

  try {
    const summary = await invoke<ImportSummary>("import_wordnet", { limit });
    suggestionCache.clear();
    await refreshStatus();
    const skipped =
      summary.skipped > 0
        ? ` · ${summary.skipped.toLocaleString()} already existed`
        : "";
    showToast(
      `Imported ${summary.imported.toLocaleString()} words${skipped}. ${summary.entries.toLocaleString()} entries indexed in ${formatDuration(summary.durationMs)}.`,
    );
    if (currentView.kind === "home") {
      renderView();
    }
  } catch (error) {
    showToast(`Import failed: ${String(error)}`, "error");
  } finally {
    importing = false;
    renderStatus();
  }
}

async function runIndex(auto = false): Promise<void> {
  if (indexing) {
    return;
  }

  indexing = true;
  renderStatus();

  try {
    const summary = await invoke<IndexSummary>("index_dictionary");
    suggestionCache.clear();
    storedIndex = {
      ...summary,
      at: new Date().toISOString(),
    };
    try {
      window.localStorage.setItem(
        LAST_INDEX_KEY,
        JSON.stringify(storedIndex),
      );
    } catch {
      // The summary is informational only.
    }
    await refreshStatus();

    if (!auto || summary.entries > 0) {
      const changes =
        summary.added + summary.updated + summary.removed > 0
          ? `${summary.added} added, ${summary.updated} updated, ${summary.removed} removed`
          : "nothing changed";
      showToast(
        `Indexed ${summary.entries.toLocaleString()} entries in ${formatDuration(summary.durationMs)} — ${changes}.`,
      );
    }
    if (currentView.kind === "home") {
      renderView();
    }
  } catch (error) {
    showToast(`Indexing failed: ${String(error)}`, "error");
  } finally {
    indexing = false;
    renderStatus();
    if (currentView.kind === "home") {
      renderView();
    }
  }
}

function openSettings(): void {
  limitSelect.value = String(settings.limit);
  exactCheckbox.checked = settings.openExact;
  kindCheckbox.checked = settings.showKind;
  renderStatus();
  modal.hidden = false;
  document.body.classList.add("modal-open");
  element<HTMLButtonElement>("#settings-close").focus();
}

function closeSettings(): void {
  modal.hidden = true;
  document.body.classList.remove("modal-open");
  searchInput.focus();
}

function focusSearch(): void {
  searchInput.focus();
  searchInput.select();
}

function bindEvents(): void {
  searchInput.addEventListener("input", () => {
    const query = searchInput.value.trim();
    window.clearTimeout(suggestionTimer);
    suggestionSerial += 1;
    activeSuggestion = -1;

    if (query.length === 0) {
      hideSuggestions();
      return;
    }

    suggestionTimer = window.setTimeout(() => {
      void requestSuggestions(query);
    }, 70);
  });

  searchInput.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown" && suggestions.length > 0) {
      event.preventDefault();
      setActiveSuggestion(activeSuggestion + 1);
      return;
    }
    if (event.key === "ArrowUp" && suggestions.length > 0) {
      event.preventDefault();
      setActiveSuggestion(activeSuggestion - 1);
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      const chosen = activeSuggestion >= 0 ? suggestions[activeSuggestion] : undefined;
      if (chosen !== undefined) {
        void runSearch(chosen);
      } else {
        void runSearch(searchInput.value);
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      hideSuggestions();
      return;
    }
    if (event.key === "Tab" && activeSuggestion >= 0) {
      const chosen = suggestions[activeSuggestion];
      if (chosen !== undefined) {
        event.preventDefault();
        searchInput.value = chosen;
        hideSuggestions();
      }
    }
  });

  searchInput.addEventListener("blur", () => {
    window.setTimeout(() => {
      if (!suggestionPanel.contains(document.activeElement)) {
        hideSuggestions();
      }
    }, 120);
  });

  suggestionPanel.addEventListener("mousedown", (event) => {
    event.preventDefault();
  });

  suggestionPanel.addEventListener("click", (event) => {
    const target = (event.target as HTMLElement).closest<HTMLElement>(
      "[data-suggestion]",
    );
    if (!target) {
      return;
    }
    const index = Number(target.dataset.suggestion ?? "-1");
    const word = suggestions[index];
    if (word !== undefined) {
      void runSearch(word);
    }
  });

  viewRoot.addEventListener("click", (event) => {
    const target = event.target as HTMLElement;
    const back = target.closest<HTMLElement>("[data-back]");
    if (back) {
      goBack();
      return;
    }

    const wordTarget = target.closest<HTMLElement>("[data-word]");
    if (wordTarget?.dataset.word) {
      void openWord(wordTarget.dataset.word);
      return;
    }

    const queryTarget = target.closest<HTMLElement>("[data-query]");
    if (queryTarget?.dataset.query) {
      void runSearch(queryTarget.dataset.query);
    }
  });

  document.addEventListener("click", (event) => {
    const target = event.target as HTMLElement;

    if (target.closest("[data-import]")) {
      void runImport();
      return;
    }
    if (target.closest("[data-index]")) {
      void runIndex();
      return;
    }
    if (target.closest("[data-settings]")) {
      openSettings();
      return;
    }
    if (target.closest("#nav-search")) {
      focusSearch();
    }
  });

  element("#settings-close").addEventListener("click", closeSettings);
  modal.addEventListener("click", (event) => {
    if (event.target === modal) {
      closeSettings();
    }
  });

  limitSelect.addEventListener("change", () => {
    settings.limit = clampLimit(Number(limitSelect.value));
    saveSettings();
  });
  exactCheckbox.addEventListener("change", () => {
    settings.openExact = exactCheckbox.checked;
    saveSettings();
  });
  kindCheckbox.addEventListener("change", () => {
    settings.showKind = kindCheckbox.checked;
    saveSettings();
    if (currentView.kind === "results") {
      renderView();
    }
  });

  document.addEventListener("keydown", (event) => {
    const target = event.target as HTMLElement;
    const typing =
      target instanceof HTMLInputElement ||
      target instanceof HTMLTextAreaElement ||
      target instanceof HTMLSelectElement;

    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
      event.preventDefault();
      focusSearch();
      return;
    }
    if (event.key === "/" && !typing) {
      event.preventDefault();
      focusSearch();
      return;
    }
    if (event.key === "Escape") {
      if (!modal.hidden) {
        closeSettings();
      } else if (!suggestionPanel.hidden) {
        hideSuggestions();
      }
    }
  });

  window.addEventListener("focus", () => {
    if (document.activeElement !== searchInput && modal.hidden) {
      searchInput.focus();
    }
  });
}

async function init(): Promise<void> {
  bindEvents();
  limitSelect.value = String(settings.limit);
  renderView();
  renderStatus();
  await refreshStatus();
  if (currentView.kind === "home") {
    renderView();
  }
  if (
    status?.dictionaryExists &&
    status.stats.entries === 0 &&
    !indexing
  ) {
    void runIndex(true);
  }
  searchInput.focus();
}

void init();

export {};
