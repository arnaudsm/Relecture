(function (scope) {
  'use strict';

  function splitsSurrogatePair(text, index) {
    return /[\uD800-\uDBFF]/.test(text.charAt(index - 1)) &&
      /[\uDC00-\uDFFF]/.test(text.charAt(index));
  }

  function formatEdits(text, edits) {
    const ranges = [];
    for (const edit of edits) {
      let { start, end, replacement } = edit;
      if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || end < start ||
          end > text.length || splitsSurrogatePair(text, start) || splitsSurrogatePair(text, end) ||
          typeof replacement !== 'string' || /[\r\n\0]/.test(replacement)) {
        throw new Error('The local engine returned an invalid correction.');
      }
      if (start === end && start > 0) {
        const last = Array.from(text.slice(0, start)).at(-1);
        start -= last.length;
        replacement = last + replacement;
      } else if (start === end && end < text.length) {
        const first = String.fromCodePoint(text.codePointAt(end));
        end += first.length;
        replacement += first;
      }
      const source = text.slice(start, end);
      if (source && source !== replacement) {
        const range = { start, end, source, replacement };
        if (Array.isArray(edit.vocabularyWords)) {
          range.vocabularyWords = edit.vocabularyWords.filter((word) => typeof word === 'string' && word);
        }
        ranges.push(range);
      }
    }
    return ranges;
  }

  function annotationRanges(text, edits) {
    return edits.map(({ start, end, id }) => ({
      start: Array.from(text.slice(0, start)).length,
      length: Array.from(text.slice(start, end)).length,
      id
    }));
  }

  const ranges = { formatEdits, annotationRanges };
  if (typeof module !== 'undefined') module.exports = ranges;
  else scope.RelectureRanges = ranges;
})(globalThis);
