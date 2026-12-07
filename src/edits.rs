use serde::Deserialize;
use similar::{Algorithm, DiffTag, TextDiff, capture_diff_slices};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_SELECTION: usize = 16_384;
pub const MAX_REVIEW_CHARS: usize = 500;
const MAX_PARAGRAPH: usize = 1_200;

#[derive(Clone, Copy, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Spelling,
    Grammar,
}

#[derive(Clone, Debug)]
pub struct Edit {
    pub range: Range<usize>,
    pub replacement: String,
    pub kind: Option<Kind>,
}

pub struct Correction {
    pub original: String,
    pub corrected: String,
    pub edits: Vec<Edit>,
}

impl Correction {
    pub(crate) fn retain_edits(&mut self, mut keep: impl FnMut(&str, &Edit) -> bool) {
        let count = self.edits.len();
        self.edits.retain(|edit| keep(&self.original, edit));
        if self.edits.len() != count {
            self.refresh_corrected();
        }
    }

    fn refresh_corrected(&mut self) {
        self.corrected = Draft::compose(&self.original, &self.edits, |_| true).text;
    }

    pub fn ignore_whitespace_only_edits(mut self) -> Self {
        self.retain_edits(|original, edit| {
            !original[edit.range.clone()].trim().is_empty() || !edit.replacement.trim().is_empty()
        });
        self
    }

    pub fn preserve_apostrophe_style(mut self) -> Self {
        let mut edits = Vec::with_capacity(self.edits.len());
        let mut changed = false;
        for edit in self.edits {
            let original = &self.original[edit.range.clone()];
            let Some(replacement) = keep_original_apostrophes(original, &edit.replacement) else {
                edits.push(edit);
                continue;
            };
            changed = true;
            edits.extend(
                find_edits(original, &replacement, &[])
                    .into_iter()
                    .map(|mut part| {
                        part.range.start += edit.range.start;
                        part.range.end += edit.range.start;
                        part.kind = edit.kind;
                        part
                    }),
            );
        }
        self.edits = edits;
        if changed {
            self.refresh_corrected();
        }
        self
    }
}

fn apostrophe_key(ch: char) -> char {
    match ch {
        '’' | 'ʼ' | '＇' => '\'',
        _ => ch,
    }
}

fn keep_original_apostrophes(original: &str, replacement: &str) -> Option<String> {
    let has_apostrophe = |ch| apostrophe_key(ch) == '\'';
    if !original.contains(has_apostrophe) || !replacement.contains(has_apostrophe) {
        return None;
    }

    let before: Vec<_> = original.chars().collect();
    let mut after: Vec<_> = replacement.chars().collect();
    let keys = |text: &[char]| text.iter().copied().map(apostrophe_key).collect::<Vec<_>>();
    // Align equal apostrophes even when letters change in the same suggested edit.
    let diff = capture_diff_slices(Algorithm::Myers, &keys(&before), &keys(&after));
    let mut changed = false;
    for op in diff.iter().filter(|op| op.tag() == DiffTag::Equal) {
        for (&old, new) in before[op.old_range()]
            .iter()
            .zip(&mut after[op.new_range()])
        {
            if old != *new {
                *new = old;
                changed = true;
            }
        }
    }
    changed.then(|| after.into_iter().collect())
}

pub fn paragraphs(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for paragraph in paragraph_blocks(text) {
        split_paragraph(text, paragraph, &mut ranges);
    }
    ranges
}

pub(crate) fn sentences(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for sentence in sentence_ranges(text) {
        split_paragraph(text, sentence, &mut ranges);
    }
    ranges
}

pub(crate) fn sentence_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for paragraph in paragraph_blocks(text) {
        let body = &text[paragraph.clone()];
        let mut start = 0;
        for (index, mark) in body.match_indices(['.', '?', '!', '…']) {
            let after = &body[index + mark.len()..];
            if after.starts_with(['.', '?', '!', '…'])
                || mark == "." && is_inline_period(&body[start..index], after)
            {
                continue;
            }
            let quotes = after.trim_start_matches([' ', '\u{00a0}', '\u{202f}']);
            let trailing = if quotes.starts_with('»') {
                quotes
            } else {
                after
            };
            let closing: usize = trailing
                .chars()
                .take_while(|ch| matches!(ch, '"' | '\'' | '”' | '’' | '»' | ')' | ']' | '}'))
                .map(char::len_utf8)
                .sum();
            let end = index + mark.len() + after.len() - trailing.len() + closing;
            ranges.push(paragraph.start + start..paragraph.start + end);
            start = end;
        }
        ranges.push(paragraph.start + start..paragraph.end);
    }
    ranges
}

fn is_inline_period(before: &str, after: &str) -> bool {
    // Decimal points, domain names, and the internal dots in abbreviations.
    if before
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
        && after.chars().next().is_some_and(char::is_alphanumeric)
    {
        return true;
    }
    if !after
        .trim_start()
        .chars()
        .next()
        .is_some_and(char::is_alphanumeric)
    {
        return false;
    }
    let word = before
        .rsplit(|ch: char| !ch.is_alphabetic())
        .next()
        .unwrap_or("");
    matches!(
        word.to_ascii_lowercase().as_str(),
        "dr" | "mr" | "mrs" | "ms" | "mme" | "mlle" | "prof" | "st" | "vs" | "fig"
    ) || matches!(word.as_bytes(), [initial] if initial.is_ascii_uppercase())
}

fn paragraph_blocks(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut paragraph_start = 0;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim().is_empty() {
            ranges.push(paragraph_start..offset);
            paragraph_start = offset + line.len();
        }
        offset += line.len();
    }
    ranges.push(paragraph_start..offset);
    ranges
}

fn split_paragraph(text: &str, paragraph: Range<usize>, output: &mut Vec<Range<usize>>) {
    let input = &text[paragraph.clone()];
    let end = paragraph.start + input.trim_end().len();
    let mut cursor = paragraph.end - input.trim_start().len();
    if cursor >= end {
        return;
    }
    while end - cursor > MAX_PARAGRAPH {
        let mut limit = cursor + MAX_PARAGRAPH;
        while !text.is_char_boundary(limit) {
            limit -= 1;
        }
        let candidate = &text[cursor..limit];
        let at_space = candidate
            .char_indices()
            .rev()
            .take_while(|(at, _)| *at > MAX_PARAGRAPH / 2)
            .find(|(_, ch)| ch.is_whitespace())
            .map(|(at, _)| cursor + at);
        let stop = at_space.unwrap_or(limit);
        output.push(cursor..stop);
        cursor = stop + text[stop..end].len() - text[stop..end].trim_start().len();
    }
    if cursor < end {
        output.push(cursor..end);
    }
}

pub fn find_edits(input: &str, corrected: &str, kinds: &[Kind]) -> Vec<Edit> {
    let left: Vec<_> = input.split_word_bounds().collect();
    let right: Vec<_> = corrected.split_word_bounds().collect();
    let offsets = |parts: &[&str]| {
        let mut offset = 0;
        std::iter::once(0)
            .chain(parts.iter().map(|part| {
                offset += part.len();
                offset
            }))
            .collect::<Vec<_>>()
    };
    let from = offsets(&left);
    let to = offsets(&right);
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .diff_slices(&left, &right);
    let mut edits = Vec::new();
    for op in diff.ops().iter().filter(|op| op.tag() != DiffTag::Equal) {
        let old = op.old_range();
        let new = op.new_range();
        let mut range = from[old.start]..from[old.end];
        let mut replacement = &corrected[to[new.start]..to[new.end]];
        while let (Some(a), Some(b)) = (
            input[range.clone()].chars().next(),
            replacement.chars().next(),
        ) {
            if a != b || !a.is_whitespace() {
                break;
            }
            range.start += a.len_utf8();
            replacement = &replacement[b.len_utf8()..];
        }
        while let (Some(a), Some(b)) = (
            input[range.clone()].chars().next_back(),
            replacement.chars().next_back(),
        ) {
            if a != b || !a.is_whitespace() {
                break;
            }
            range.end -= a.len_utf8();
            replacement = &replacement[..replacement.len() - b.len_utf8()];
        }
        edits.push(Edit {
            range,
            replacement: replacement.into(),
            kind: None,
        });
    }
    if edits.len() == kinds.len() {
        for (edit, kind) in edits.iter_mut().zip(kinds) {
            edit.kind = Some(*kind);
        }
    }
    edits
}

pub struct Draft {
    pub text: String,
    pub ranges: Vec<Range<usize>>,
}

impl Draft {
    pub fn new(original: &str, edits: &[Edit], accepted: &[bool]) -> Self {
        assert_eq!(edits.len(), accepted.len());
        Self::compose(original, edits, |index| accepted[index])
    }

    fn compose(original: &str, edits: &[Edit], accepted: impl Fn(usize) -> bool) -> Self {
        let mut text = String::with_capacity(original.len());
        let mut ranges = Vec::with_capacity(edits.len());
        let mut cursor = 0;
        for (index, edit) in edits.iter().enumerate() {
            text.push_str(&original[cursor..edit.range.start]);
            let start = text.len();
            let passage = if accepted(index) {
                &edit.replacement
            } else {
                &original[edit.range.clone()]
            };
            text.push_str(passage);
            ranges.push(start..text.len());
            cursor = edit.range.end;
        }
        text.push_str(&original[cursor..]);
        Self { text, ranges }
    }

    pub fn underline_range(&self, index: usize) -> Range<usize> {
        underline_range(&self.text, &self.ranges[index])
    }

    pub fn character_offset(&self, byte: usize) -> i32 {
        self.text[..byte].chars().count() as i32
    }
}

fn underline_range(text: &str, range: &Range<usize>) -> Range<usize> {
    if !range.is_empty() {
        return range.clone();
    }
    let at = range.start;
    if let Some((start, word)) = text[..at]
        .split_word_bound_indices()
        .rev()
        .find(|(_, part)| !part.trim().is_empty())
    {
        return start..start + word.len();
    }
    text[at..]
        .split_word_bound_indices()
        .find(|(_, part)| !part.trim().is_empty())
        .map_or(at..at, |(start, word)| at + start..at + start + word.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_sentences_and_keeps_offsets_in_the_original() {
        let text = "  J’étair triste.  « Oh non?! »\r\nIl conu la guerre.\r\n\r\n    déjà";
        let parts: Vec<_> = sentences(text)
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(
            parts,
            [
                "J’étair triste.",
                "« Oh non?! »",
                "Il conu la guerre.",
                "déjà"
            ]
        );
    }

    #[test]
    fn keeps_numbers_abbreviations_and_wrapped_lines_in_their_sentence() {
        let text = "Dr. Ruiz saw 3.14 on example.org. puis il\ncontinua!Next one?";
        let parts: Vec<_> = sentences(text)
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(
            parts,
            [
                "Dr. Ruiz saw 3.14 on example.org.",
                "puis il\ncontinua!",
                "Next one?"
            ]
        );
    }

    #[test]
    fn a_long_sentence_does_not_change_the_next_sentence_boundary() {
        let text = format!("{}! Il conu.", "é".repeat(MAX_PARAGRAPH));
        let parts = sentences(&text);
        assert!(parts.iter().all(|range| range.len() <= MAX_PARAGRAPH));
        assert_eq!(&text[parts.last().unwrap().clone()], "Il conu.");
        assert_eq!(sentences(" \r\n\n "), Vec::<Range<usize>>::new());
    }

    fn proofread(original: &str, corrected: &str) -> Correction {
        Correction {
            original: original.into(),
            corrected: corrected.into(),
            edits: find_edits(original, corrected, &[]),
        }
        .preserve_apostrophe_style()
    }

    #[test]
    fn ignores_apostrophe_glyph_swaps() {
        for original_glyph in ['\'', '’', 'ʼ', '＇'] {
            for suggested_glyph in ['\'', '’', 'ʼ', '＇'] {
                let original = format!("If you don{original_glyph}t agree, say so.");
                let suggested = format!("If you don{suggested_glyph}t agree, say so.");
                let correction = proofread(&original, &suggested);
                assert!(correction.edits.is_empty());
                assert_eq!(correction.corrected, original);
            }
        }
    }

    #[test]
    fn preserves_real_changes_to_the_same_word_and_to_apostrophe_placement() {
        let contraction = proofread("I’vee booked it.", "I've booked it.");
        assert_eq!(contraction.edits.len(), 1);
        assert_eq!(contraction.edits[0].replacement, "I’ve");
        assert_eq!(contraction.corrected, "I’ve booked it.");

        let english = proofread("I dont think it'ss o’clock.", "I don't think its o'clock.");
        assert_eq!(english.edits.len(), 2);
        assert_eq!(english.corrected, "I don't think its o’clock.");
        assert_eq!(proofread("‘Hello‘", "‘Hello’").corrected, "‘Hello’");
    }

    #[test]
    fn isolates_a_real_correction_inside_a_mixed_suggestion() {
        let original = "After they’ve arived.";
        let correction = Correction {
            original: original.into(),
            corrected: "After they've arrived.".into(),
            edits: vec![Edit {
                range: "After ".len()..original.len(),
                replacement: "they've arrived.".into(),
                kind: Some(Kind::Spelling),
            }],
        }
        .preserve_apostrophe_style();

        assert_eq!(correction.corrected, "After they’ve arrived.");
        assert_eq!(correction.edits.len(), 1);
        let edit = &correction.edits[0];
        assert_eq!(&original[edit.range.clone()], "arived");
        assert_eq!(edit.replacement, "arrived");
        assert_eq!(edit.kind, Some(Kind::Spelling));
    }

    #[test]
    fn applies_only_the_accepted_edit_and_keeps_unicode() {
        let old = "I’vve seen the mouze today.";
        let new = "I’ve seen the mouse today.";
        let edits = find_edits(old, new, &[Kind::Grammar, Kind::Spelling]);
        assert!(edits.len() >= 2);
        let mut accepted = vec![false; edits.len()];
        accepted[0] = true;
        assert_eq!(
            Draft::new(old, &edits, &accepted).text,
            "I’ve seen the mouze today."
        );
        let draft = Draft::new(old, &edits, &accepted);
        assert_eq!(&draft.text[draft.ranges[0].clone()], "I’ve");
        assert_eq!(
            &draft.text[draft.ranges[1].clone()],
            &old[edits[1].range.clone()]
        );
        assert_eq!(Draft::new(old, &edits, &vec![true; edits.len()]).text, new);
    }

    #[test]
    fn preserves_separators_and_handles_long_utf8() {
        let text = format!("  Hello!  \r\n\r\n{}   ", "🦊".repeat(450));
        let ranges = paragraphs(&text);
        assert_eq!(&text[ranges[0].clone()], "Hello!");
        assert_eq!(&text[ranges[0].end..ranges[1].start], "  \r\n\r\n");
        assert_eq!(ranges[1].len(), MAX_PARAGRAPH);
        assert_eq!(&text[ranges[2].end..], "   ");
    }

    #[test]
    fn keeps_wrapped_sentences_in_the_same_paragraph() {
        let text = "We left the groceries\nby the door. Everything is fine.\n  \nIt is late.";
        let ranges = paragraphs(text);
        assert_eq!(ranges.len(), 2);
        assert_eq!(
            &text[ranges[0].clone()],
            "We left the groceries\nby the door. Everything is fine."
        );
        assert_eq!(&text[ranges[0].end..ranges[1].start], "\n  \n");
    }

    #[test]
    fn keeps_line_breaks_when_the_model_reflows_text() {
        let original = "J'étair très triste d'avoir perdu mon chien.\nUn chasseur sachent chasser sait chasser sans son chien.\nLa Place Tiananmen a conu un massacre.";
        let suggestion = "J'étais très triste d'avoir perdu mon chien. Un chasseur sachant chasser sait chasser sans son chien. La Place Tiananmen a connu un massacre.";
        let correction = proofread(original, suggestion);
        let blank_edits: Vec<_> = correction
            .edits
            .iter()
            .filter(|edit| edit.replacement.trim().is_empty())
            .map(|edit| (&original[edit.range.clone()], edit.replacement.as_str()))
            .collect();
        assert_eq!(blank_edits, [("\n", " "), ("\n", " ")]);

        let correction = correction.ignore_whitespace_only_edits();
        assert_eq!(correction.edits.len(), 3);
        assert_eq!(
            correction.corrected,
            "J'étais très triste d'avoir perdu mon chien.\nUn chasseur sachant chasser sait chasser sans son chien.\nLa Place Tiananmen a connu un massacre."
        );
    }

    #[test]
    fn keeps_real_deletions_when_ignoring_whitespace_edits() {
        let correction = proofread("I am am here.", "I am here.").ignore_whitespace_only_edits();
        assert_eq!(correction.edits.len(), 1);
        assert!(correction.edits[0].replacement.is_empty());
        assert_eq!(correction.corrected, "I am here.");
    }

    #[test]
    fn deletion_and_insertion_reconstruct_exactly() {
        let old = "I very happy !";
        let new = "I am very happy!";
        let edits = find_edits(old, new, &[]);
        assert!(edits.iter().any(|e| e.range.is_empty()));
        assert!(edits.iter().any(|e| e.replacement.is_empty()));
        let original = Draft::new(old, &edits, &vec![false; edits.len()]);
        let corrected = Draft::new(old, &edits, &vec![true; edits.len()]);
        assert_eq!(original.text, old);
        assert_eq!(corrected.text, new);
        for index in 0..edits.len() {
            assert!(!original.underline_range(index).is_empty());
            assert!(!corrected.underline_range(index).is_empty());
        }
    }
}
