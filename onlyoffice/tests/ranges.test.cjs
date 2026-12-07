const { test } = require('node:test');
const assert = require('node:assert/strict');
const { formatEdits, annotationRanges } = require('../plugin/ranges.js');

test('converts an edit after an emoji to a native annotation range', () => {
  const text = '🌱 mistkae';
  const [edit] = formatEdits(text, [{ start: 3, end: 10, replacement: 'mistake' }]);
  assert.equal(edit.source, 'mistkae');
  assert.deepEqual(annotationRanges(text, [{ ...edit, id: 'one' }]), [{ start: 2, length: 7, id: 'one' }]);
});

test('gives insertions a span to click while keeping the adjacent character', () => {
  assert.deepEqual(formatEdits('🌱', [{ start: 2, end: 2, replacement: '!' }]), [
    { start: 0, end: 2, source: '🌱', replacement: '🌱!' }
  ]);
  assert.deepEqual(formatEdits('word', [{ start: 0, end: 0, replacement: 'A ' }]), [
    { start: 0, end: 1, source: 'w', replacement: 'A w' }
  ]);
});

test('rejects invalid spans and never renders a no-op correction', () => {
  assert.throws(() => formatEdits('word', [{ start: 0, end: 9, replacement: 'text' }]));
  assert.deepEqual(formatEdits('word', [{ start: 0, end: 4, replacement: 'word' }]), []);
});

test('rejects offsets that split an emoji in UTF-16', () => {
  for (const [start, end] of [[1, 1], [1, 2], [0, 1]]) {
    assert.throws(() => formatEdits('🌱', [{ start, end, replacement: 'x' }]));
  }
});
