'use strict';

const plugin = window.Asc.plugin;
const suggestionPopup = document.getElementById('suggestion-popup');
const suggestionList = document.getElementById('suggestions');
const { formatEdits, annotationRanges } = window.RelectureRanges;
const reviewUrl = 'http://127.0.0.1:39150/onlyoffice/review';
const vocabularyUrl = 'http://127.0.0.1:39150/onlyoffice/vocabulary';
const statusUrl = 'http://127.0.0.1:39150/onlyoffice/status';
// ONLYOFFICE renders annotation names containing 'grammar' in blue.
const annotationName = 'relecture-grammar';
const reviewDelay = 750;
const busyRetryDelay = 1200;
const unavailableRetryDelay = 5000;
const documentLimit = 500;
const records = new Map();
const queue = new Map();
let running = false;
let retryTimer;
let revision = 0;
let active = true;
let activeSuggestion;
let initialized = false;
let vocabularyRevision;
let vocabularyTimer;

function method(name, args = []) {
  return new Promise((resolve) => plugin.executeMethod(name, args, resolve));
}

function replaceSelection(replacement) {
  if (replacement === '') return method('RemoveSelectedContent');
  return method('ReplaceTextSmart', [[replacement]]);
}

async function requestJson(url, { payload, timeout }) {
  const options = { signal: AbortSignal.timeout(timeout), cache: 'no-store', redirect: 'error' };
  if (payload !== undefined) {
    options.method = 'POST';
    options.headers = { 'Content-Type': 'application/json' };
    options.body = JSON.stringify(payload);
  }
  let response;
  try {
    response = await fetch(url, options);
  } catch {
    const error = new Error('Could not reach the Relecture desktop app.');
    error.status = 0;
    throw error;
  }

  const result = await response.json().catch(() => undefined);
  if (!response.ok || !result) {
    const error = new Error(result?.error ?? 'Invalid response from the Relecture desktop app.');
    error.status = response.status;
    throw error;
  }
  return result;
}

function eligible(text) {
  return typeof text === 'string' && text.trim() && Array.from(text).length <= documentLimit &&
    !/[\r\n\0]/.test(text);
}

function annotate({ paragraphId, recalcId, text }, edits) {
  return method('AnnotateParagraph', [{
    type: 'highlightText', name: annotationName, paragraphId, recalcId,
    ranges: annotationRanges(text, edits)
  }]);
}

function onParagraph(event) {
  if (!active || !event?.paragraphId) return;
  const id = event.paragraphId;
  const previous = records.get(id);
  if (previous?.recalcId === event.recalcId && previous.text === event.text) return;
  clearTimeout(previous?.timer);
  queue.delete(id);
  const entry = { ...event, edits: [] };
  records.set(id, entry);
  if (previous?.edits.length) {
    if (activeSuggestion?.entry === previous) closeSuggestion();
    void annotate(entry, []);
  }
  if (eligible(entry.text)) schedule(entry);
}

function schedule(entry, delay = reviewDelay) {
  clearTimeout(entry.timer);
  entry.timer = setTimeout(() => {
    queue.set(entry.paragraphId, entry);
    void processQueue();
  }, delay);
}

async function processQueue() {
  if (running || retryTimer !== undefined) return;
  running = true;
  try {
    while (queue.size) {
      const [id, entry] = queue.entries().next().value;
      queue.delete(id);
      if (!active || records.get(id) !== entry) continue;
      try {
        const result = await requestJson(reviewUrl, {
          payload: { text: entry.text }, timeout: 320_000
        });
        if (active && records.get(id) === entry) {
          refreshVocabulary(result.vocabularyRevision, { reviewed: entry });
          entry.edits = formatEdits(entry.text, result.edits).map((edit) => ({
            ...edit, id: `edit-${++revision}`
          }));
          await annotate(entry, entry.edits);
        }
      } catch (problem) {
        if (records.get(id) !== entry || !active) continue;
        if (problem.status === 409 && (entry.retries ?? 0) < 3) {
          entry.retries = (entry.retries ?? 0) + 1;
          schedule(entry, busyRetryDelay);
        } else if (problem.status === 412 || problem.status === 0) {
          // One retry timer serves the entire editor while the desktop app
          // starts or downloads its model. Keep the latest version of each paragraph.
          queue.set(id, entry);
          retryTimer = setTimeout(() => {
            retryTimer = undefined;
            void processQueue();
          }, unavailableRetryDelay);
          return;
        } else {
          console.warn('[Relecture]', problem.message);
        }
      }
    }
  } finally {
    running = false;
  }
}

function stopProofreading() {
  active = false;
  clearTimeout(retryTimer);
  retryTimer = undefined;
  clearInterval(vocabularyTimer);
  vocabularyTimer = undefined;
  vocabularyRevision = undefined;
  queue.clear();
  closeSuggestion();
  for (const entry of records.values()) {
    clearTimeout(entry.timer);
    if (entry.edits.length) void annotate(entry, []);
  }
  records.clear();
}

function refreshVocabulary(revision, { fromChoice = false, reviewed } = {}) {
  const changed = typeof revision === 'string' && vocabularyRevision !== undefined &&
    vocabularyRevision !== revision;
  if (typeof revision === 'string') vocabularyRevision = revision;
  if (!changed && !fromChoice) return;
  closeSuggestion({ restoreFocus: fromChoice });
  for (const [id, entry] of records) {
    if (entry === reviewed || !eligible(entry.text)) continue;
    clearTimeout(entry.timer);
    queue.delete(id);
    // Replace the entry so a review started before the change cannot overwrite it.
    const updated = { ...entry, edits: [], retries: 0 };
    records.set(id, updated);
    if (entry.edits.length) void annotate(updated, []);
    schedule(updated, 0);
  }
}

async function checkVocabulary() {
  if (!active || !records.size) return;
  const requestedRevision = vocabularyRevision;
  try {
    const { vocabularyRevision: received } = await requestJson(statusUrl, { timeout: 2000 });
    if (active && vocabularyRevision === requestedRevision) refreshVocabulary(received);
  } catch {
    // Relecture may be closed. The next local check will pick up changes.
  }
}

function closeSuggestion({ restoreFocus = false } = {}) {
  if (!activeSuggestion) return;
  activeSuggestion = undefined;
  suggestionPopup.hidden = true;
  void method('UnShowInputHelper', [plugin.guid, false]);
  if (restoreFocus) void method('FocusEditor');
}

function showSuggestion(suggestion, elements) {
  activeSuggestion = suggestion;
  suggestionList.replaceChildren(...elements);
  suggestionPopup.hidden = false;
  // The hidden editor iframe can be narrower than the menu before it opens.
  const width = 284;
  suggestionList.style.width = `${width}px`;
  const height = Math.min(250, suggestionList.scrollHeight);
  suggestionList.style.width = '';
  void method('ShowInputHelper', [plugin.guid, width, height, true]).then(() => {
    if (activeSuggestion === suggestion) suggestionList.querySelector('button')?.focus();
  });
}

function choice(label, onClick) {
  const button = document.createElement('button');
  button.className = 'choice';
  button.textContent = label;
  button.addEventListener('click', onClick);
  return button;
}

async function acceptSuggestion(suggestion, edit) {
  const { entry } = suggestion;
  if (activeSuggestion !== suggestion || suggestion.applying || records.get(entry.paragraphId) !== entry) return;
  suggestion.applying = true;
  const range = { paragraphId: entry.paragraphId, rangeId: edit.id, name: annotationName };
  await method('SelectAnnotationRange', [range]);
  const selected = await method('GetSelectedText', [{ Numbering: false, Math: false }]);
  if (activeSuggestion !== suggestion) return;
  if (selected !== edit.source) {
    closeSuggestion({ restoreFocus: true });
    return;
  }
  closeSuggestion();
  await method('StartAction', ['GroupActions']);
  try {
    if (!active || records.get(entry.paragraphId) !== entry) return;
    await replaceSelection(edit.replacement);
    await new Promise((resolve) => plugin.callCommand(function () {
      Api.GetDocument().RemoveSelection();
    }, false, false, resolve));
    await method('RemoveAnnotationRange', [range]);
    entry.edits = entry.edits.filter(({ id }) => id !== edit.id);
  } finally {
    await method('EndAction', ['GroupActions']);
    await method('FocusEditor');
  }
}

async function addToVocabulary(suggestion, word, button) {
  if (activeSuggestion !== suggestion || suggestion.applying) return;
  suggestion.applying = true;
  try {
    const result = await requestJson(vocabularyUrl, { payload: { word }, timeout: 5000 });
    if (active) refreshVocabulary(result.vocabularyRevision, { fromChoice: true });
  } catch (problem) {
    console.warn('[Relecture]', problem.message);
    if (activeSuggestion === suggestion) {
      button.textContent = 'Retry adding to vocabulary';
      button.title = problem.message;
    }
  } finally {
    suggestion.applying = false;
  }
}

function onClickAnnotation(event) {
  if (event?.name !== annotationName || !active) return;
  const entry = records.get(event.paragraphId);
  const edits = entry?.edits.filter(({ id }) => event.ranges?.includes(id));
  if (!edits?.length) return;
  const suggestion = { entry };
  const choices = edits.map((edit) => choice(
    edit.replacement || '[Remove]',
    () => void acceptSuggestion(suggestion, edit),
  ));
  const words = [...new Set(edits.flatMap((edit) => edit.vocabularyWords ?? []))];
  for (const word of words) {
    const label = words.length === 1 ? 'Add to vocabulary' : `Add “${word}” to vocabulary`;
    const button = choice(label, () => void addToVocabulary(suggestion, word, button));
    choices.push(button);
  }
  showSuggestion(suggestion, choices);
}

function setSuggestionTheme(theme) {
  if (!theme) return;
  const scheme = (theme.type ?? theme.Type) === 'dark' ? 'dark' : 'light';
  suggestionPopup.dataset.theme = scheme;
  suggestionPopup.style.colorScheme = scheme;
  for (const [property, value] of [
    ['--suggestion-background', theme['background-normal']],
    ['--suggestion-text', theme['text-normal']]
  ]) {
    if (value) suggestionPopup.style.setProperty(property, value);
  }
}

function bindSuggestionKeys() {
  document.addEventListener('keydown', (event) => {
    if (!activeSuggestion) return;
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeSuggestion({ restoreFocus: true });
      return;
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const buttons = Array.from(suggestionList.children);
    const current = buttons.indexOf(document.activeElement);
    const step = event.key === 'ArrowDown' ? 1 : -1;
    event.preventDefault();
    event.stopPropagation();
    const next = current === -1 ? (step > 0 ? 0 : buttons.length - 1) : (current + step + buttons.length) % buttons.length;
    buttons[next]?.focus();
  });
}

plugin.init = function () {
  active = true;
  vocabularyTimer ??= setInterval(() => void checkVocabulary(), 8000);
  if (initialized) return;
  initialized = true;
  bindSuggestionKeys();
  setSuggestionTheme(plugin.theme);
  plugin.attachEditorEvent('onParagraphText', onParagraph);
  plugin.attachEditorEvent('onClickAnnotation', onClickAnnotation);
  plugin.attachEditorEvent('onBlurAnnotation', (event) => {
    if (event?.name === annotationName && activeSuggestion?.entry) closeSuggestion();
  });
  plugin.attachEditorEvent('onParagraphRemove', ({ paragraphId } = {}) => {
    clearTimeout(records.get(paragraphId)?.timer);
    records.delete(paragraphId);
    queue.delete(paragraphId);
  });
};

plugin.onThemeChanged = function (theme) {
  plugin.onThemeChangedBase?.(theme);
  setSuggestionTheme(theme);
};

plugin.button = function (id) {
  if (id === -1) stopProofreading();
};
