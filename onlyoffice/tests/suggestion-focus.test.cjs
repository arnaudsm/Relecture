const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
const assert = require('node:assert/strict');
const RelectureRanges = require('../plugin/ranges.js');

const source = readFileSync(join(__dirname, '../plugin/plugin.js'), 'utf8');

function editor(replacement = 'mistake', globals = {}) {
  const calls = [];
  const methodArgs = new Map();
  const events = new Map();
  const editorEvents = new Map();
  const controls = {
    'suggestion-popup': { hidden: true },
    suggestions: {
      style: {},
      scrollHeight: 38,
      replaceChildren: (...buttons) => calls.push(buttons.map(({ textContent }) => textContent)),
      querySelector: () => null,
    }
  };
  const document = {
    getElementById: (id) => controls[id],
    addEventListener: (event, handler) => events.set(event, handler),
    createElement: () => ({ addEventListener() {}, setAttribute() {} })
  };
  const Asc = { scope: {}, plugin: {
    attachEditorEvent(name, handler) { editorEvents.set(name, handler); },
    executeMethod(name, args, callback) {
      calls.push(name);
      methodArgs.set(name, args);
      callback(name === 'GetSelectedText' ? 'mistkae' : undefined);
    },
    callCommand(_command, _close, _recalculate, callback) { callback(); }
  } };
  const context = vm.createContext({
    setInterval: () => 1,
    vocabularyWords: undefined,
    ...globals, Asc, document, replacement, window: { Asc, RelectureRanges }
  });
  vm.runInContext(source, context);
  vm.runInContext(`
    bindSuggestionKeys();
    records.set('p', { paragraphId: 'p', text: 'mistkae', edits: [{ id: 'e', source: 'mistkae', replacement, vocabularyWords }] });
    onClickAnnotation({ name: annotationName, paragraphId: 'p', ranges: ['e'] });
  `, context);
  return { calls, controls, events, editorEvents, methodArgs, context };
}

test('it renders the choices before sizing and showing the cursor helper', () => {
  const { calls, controls, methodArgs } = editor();
  assert.deepEqual(calls, [['mistake'], 'ShowInputHelper']);
  assert.equal(methodArgs.get('ShowInputHelper')[2], 38);
  assert.equal(controls.suggestions.style.width, '');
  assert.equal(controls['suggestion-popup'].hidden, false);
});

test('Escape hides the suggestions and restores editor focus', () => {
  const { calls, controls, events } = editor();
  events.get('keydown')({ key: 'Escape', preventDefault() {}, stopPropagation() {} });
  assert.deepEqual(calls.slice(-2), ['UnShowInputHelper', 'FocusEditor']);
  assert.equal(controls['suggestion-popup'].hidden, true);
});

test('a passive close sends no additional focus command', () => {
  const { calls, context } = editor();
  vm.runInContext('closeSuggestion()', context);
  assert.deepEqual(calls.slice(-1), ['UnShowInputHelper']);
});

test('a deletion displays [Remove] and deletes the annotated text', async () => {
  const { calls, context } = editor('');
  assert.deepEqual(calls[0], ['[Remove]']);
  await vm.runInContext('acceptSuggestion(activeSuggestion, activeSuggestion.entry.edits[0])', context);
  assert.ok(calls.includes('RemoveSelectedContent'));
  assert.ok(!calls.includes('ReplaceTextSmart'));
});

test('the plugin listens for native annotation events', () => {
  const { context, editorEvents } = editor();
  vm.runInContext('Asc.plugin.init()', context);
  assert.deepEqual([...editorEvents.keys()], [
    'onParagraphText', 'onClickAnnotation', 'onBlurAnnotation', 'onParagraphRemove'
  ]);
});

test('adding a French word saves it locally and refreshes the paragraph without replacing text', async () => {
  const requests = [];
  const timers = [];
  const { context, calls } = editor('mistral', {
    vocabularyWords: ['mìstral'],
    AbortSignal,
    setTimeout(callback) { timers.push(callback); return timers.length; },
    clearTimeout() {},
    async fetch(url, { body }) {
      requests.push([url, JSON.parse(body)]);
      return {
        ok: true, status: 200,
        json: async () => ({ vocabularyRevision: 'added', edits: [] })
      };
    }
  });
  assert.deepEqual(calls[0], ['mistral', 'Add to vocabulary']);
  await vm.runInContext('addToVocabulary(activeSuggestion, "mìstral", {})', context);
  assert.deepEqual(requests[0], ['http://127.0.0.1:39150/onlyoffice/vocabulary', { word: 'mìstral' }]);
  assert.ok(calls.includes('UnShowInputHelper'));
  assert.ok(!calls.includes('ReplaceTextSmart'));
  timers.shift()();
  await new Promise(setImmediate);
  assert.equal(requests[1][0], 'http://127.0.0.1:39150/onlyoffice/review');
  assert.ok(calls.includes('AnnotateParagraph'));
});

test('automatically retries a paragraph while the model is downloading', async () => {
  const requests = [];
  const timers = [];
  const { context, calls } = editor('mistake', {
    AbortSignal,
    setTimeout(callback) { timers.push(callback); return timers.length; },
    fetch(url, { body }) {
      requests.push(JSON.parse(body));
      const ready = requests.length > 1;
      return Promise.resolve({
        ok: ready,
        status: ready ? 200 : 412,
        json: async () => ready
          ? { edits: [{ start: 0, end: 7, replacement: 'mistake' }] }
          : { error: 'The model is downloading.' }
      });
    }
  });
  vm.runInContext(`
    const entry = { paragraphId: 'p2', recalcId: 'r1', text: 'mistkae', edits: [] };
    records.set('p2', entry);
    queue.set('p2', entry);
  `, context);
  await vm.runInContext('processQueue()', context);
  assert.equal(requests.length, 1);
  assert.equal(timers.length, 1);
  timers.shift()();
  await new Promise(setImmediate);
  assert.deepEqual(requests, [{ text: 'mistkae' }, { text: 'mistkae' }]);
  assert.ok(calls.includes('AnnotateParagraph'));
});

test('a review from a newer vocabulary invalidates the other paragraphs immediately', async () => {
  const timers = [];
  const { context, calls, controls } = editor('mistake', {
    AbortSignal,
    clearTimeout() {},
    setTimeout(callback) { timers.push(callback); return timers.length; },
    async fetch() {
      return { ok: true, json: async () => ({ vocabularyRevision: 'new', edits: [] }) };
    }
  });
  vm.runInContext(`
    vocabularyRevision = 'old';
    const entry = { paragraphId: 'p2', recalcId: 'r1', text: 'Other text', edits: [] };
    records.set('p2', entry);
    queue.set('p2', entry);
  `, context);

  await vm.runInContext('processQueue()', context);
  assert.equal(controls['suggestion-popup'].hidden, true);
  assert.equal(vm.runInContext("records.get('p').edits.length", context), 0);
  assert.equal(timers.length, 1);
  assert.ok(calls.includes('AnnotateParagraph'));
});

test('does not apply an edit invalidated while the editor starts the undo group', async () => {
  const { context, calls } = editor();
  vm.runInContext(`
    const executeMethod = plugin.executeMethod;
    plugin.executeMethod = (name, args, callback) => {
      if (name === 'StartAction') records.delete('p');
      return executeMethod(name, args, callback);
    };
  `, context);
  await vm.runInContext('acceptSuggestion(activeSuggestion, activeSuggestion.entry.edits[0])', context);
  assert.ok(!calls.includes('ReplaceTextSmart'));
  assert.ok(calls.includes('EndAction'));
});

test('a model-unavailable response still retries if its body is malformed', async () => {
  const { context } = editor('mistake', {
    AbortSignal,
    async fetch() {
      return { ok: false, status: 412, async json() { throw new SyntaxError('no JSON'); } };
    }
  });
  await assert.rejects(
    vm.runInContext("requestJson(reviewUrl, { timeout: 10 })", context),
    { status: 412 },
  );
});
