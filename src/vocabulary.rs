use crate::edits::{self, Correction, Edit};
use gtk::glib;
use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffTag, capture_diff_slices};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub struct Vocabulary(BTreeMap<String, String>);

impl Vocabulary {
    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.0.values().map(String::as_str)
    }

    pub fn revision(&self) -> String {
        let mut hash = DefaultHasher::new();
        self.0.hash(&mut hash);
        format!("{:016x}", hash.finish())
    }

    pub(crate) fn insert(&mut self, word: &str) -> bool {
        let std::collections::btree_map::Entry::Vacant(entry) = self.0.entry(normalize(word))
        else {
            return false;
        };
        entry.insert(word.into());
        true
    }

    pub(crate) fn remove(&mut self, word: &str) {
        self.0.remove(&normalize(word));
    }

    pub fn contains(&self, word: &str) -> bool {
        let word = normalize(word);
        self.0.contains_key(&word)
            || without_elision(&word).is_some_and(|rest| self.0.contains_key(rest))
    }

    pub fn blocked_edits(&self, correction: &Correction) -> Vec<bool> {
        let text = &correction.original;
        let protected: Vec<_> = edits::sentence_ranges(text)
            .into_iter()
            .flat_map(|sentence| {
                words(&text[sentence.clone()])
                    .enumerate()
                    .filter(|(index, (_, word))| {
                        self.contains(word) || *index != 0 && word.chars().any(char::is_uppercase)
                    })
                    .map(move |(_, (start, word))| {
                        sentence.start + start..sentence.start + start + word.len()
                    })
            })
            .collect();
        correction
            .edits
            .iter()
            .map(|edit| protected.iter().any(|word| affects_word(edit, word)))
            .collect()
    }

    pub fn filter(&self, mut correction: Correction) -> Correction {
        correction = correction.prepare_for_review();
        let mut blocked = self.blocked_edits(&correction).into_iter();
        correction.retain_edits(|_, _| !blocked.next().unwrap());
        correction
    }
}

impl Correction {
    pub fn prepare_for_review(self) -> Self {
        self.preserve_apostrophe_style()
            .split_on_unchanged_words()
            .separate_word_punctuation()
            .ignore_whitespace_only_edits()
    }

    fn split_on_unchanged_words(mut self) -> Self {
        let original = &self.original;
        let mut pending = self.edits.into_iter().peekable();
        let groups = std::iter::from_fn(move || {
            let mut edit = pending.next()?;
            while pending.peek().is_some_and(|next| {
                original[edit.range.end..next.range.start]
                    .chars()
                    .all(char::is_whitespace)
            }) {
                let next = pending.next().unwrap();
                edit.replacement
                    .push_str(&original[edit.range.end..next.range.start]);
                edit.replacement.push_str(&next.replacement);
                edit.range.end = next.range.end;
                if edit.kind != next.kind {
                    edit.kind = None;
                }
            }
            Some(edit)
        });
        self.edits = groups
            .flat_map(|edit| {
                let old = &original[edit.range.clone()];
                let left: Vec<_> = words(old).collect();
                let right: Vec<_> = words(&edit.replacement).collect();
                let old_tokens: Vec<_> = left.iter().map(|(_, word)| *word).collect();
                let new_tokens: Vec<_> = right.iter().map(|(_, word)| *word).collect();
                let mut chunks = Vec::new();
                let (mut from, mut to) = (0, 0);
                let mut keep_change =
                    |start: usize, end: usize, replacement_start: usize, replacement_end: usize| {
                        let replacement = &edit.replacement[replacement_start..replacement_end];
                        if &old[start..end] != replacement {
                            let offset = edit.range.start + start;
                            chunks.extend(
                                edits::find_edits(&old[start..end], replacement, &[])
                                    .into_iter()
                                    .map(|mut part| {
                                        part.range.start += offset;
                                        part.range.end += offset;
                                        part.kind = edit.kind;
                                        part
                                    }),
                            );
                        }
                    };
                // Whitespace can make a diff hunk span an unchanged word. Prefer
                // that word as an anchor so formatting changes remain independent.
                for operation in capture_diff_slices(Algorithm::Myers, &old_tokens, &new_tokens) {
                    if operation.tag() != DiffTag::Equal {
                        continue;
                    }
                    for ((a, word), (b, _)) in left[operation.old_range()]
                        .iter()
                        .zip(&right[operation.new_range()])
                    {
                        keep_change(from, *a, to, *b);
                        from = a + word.len();
                        to = b + word.len();
                    }
                }
                keep_change(from, old.len(), to, edit.replacement.len());
                chunks
            })
            .collect();
        self
    }

    fn separate_word_punctuation(mut self) -> Self {
        let original = &self.original;
        self.edits = self
            .edits
            .into_iter()
            .flat_map(|edit| {
                let old = &original[edit.range.clone()];
                let (Some((a, before)), Some((b, after))) =
                    (single_word(old), single_word(&edit.replacement))
                else {
                    return vec![edit];
                };
                if a == 0
                    && b == 0
                    && before.len() == old.len()
                    && after.len() == edit.replacement.len()
                {
                    return vec![edit];
                }
                // A word and its punctuation can share a diff hunk even when either
                // can be corrected independently.
                [
                    (0..a, &edit.replacement[..b]),
                    (a..a + before.len(), after),
                    (
                        a + before.len()..old.len(),
                        &edit.replacement[b + after.len()..],
                    ),
                ]
                .into_iter()
                .filter(|(range, replacement)| &old[range.clone()] != *replacement)
                .map(|(range, replacement)| Edit {
                    range: edit.range.start + range.start..edit.range.start + range.end,
                    replacement: replacement.into(),
                    kind: edit.kind,
                })
                .collect()
            })
            .collect();
        self
    }
}

#[derive(Debug)]
pub struct InvalidWord;

impl std::fmt::Display for InvalidWord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Enter one word. You can include an apostrophe or hyphen.")
    }
}

impl std::error::Error for InvalidWord {}

pub fn validate_word(input: &str) -> Result<&str, InvalidWord> {
    let word = input.trim();
    if word.len() <= 256 && words(word).next() == Some((0, word)) {
        Ok(word)
    } else {
        Err(InvalidWord)
    }
}

pub fn words_for_edit<'a>(text: &'a str, edit: &Edit) -> impl Iterator<Item = &'a str> {
    let range = edit.range.clone();
    words(text).filter_map(move |(start, word)| {
        overlaps(&range, &(start..start + word.len())).then_some(word)
    })
}

fn words(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_inclusive(char::is_whitespace)
        .scan(0, |offset, chunk| {
            let start = *offset;
            *offset += chunk.len();
            Some((start, chunk.trim_end()))
        })
        .flat_map(|(start, chunk)| {
            words_in_chunk(chunk).map(move |(offset, word)| (start + offset, word))
        })
}

fn words_in_chunk(chunk: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut parts = chunk.unicode_word_indices().peekable();
    std::iter::from_fn(move || {
        let (start, part) = parts.next()?;
        let mut end = start + part.len();
        while let Some(&(next, part)) = parts.peek() {
            if !matches!(&chunk[end..next], "-" | "\u{2010}" | "\u{2011}") {
                break;
            }
            end = next + part.len();
            parts.next();
        }
        Some((start, &chunk[start..end]))
    })
    .filter(|(_, word)| word.chars().any(char::is_alphabetic))
}

fn single_word(text: &str) -> Option<(usize, &str)> {
    let mut parts = words(text);
    let first = parts.next()?;
    parts.next().is_none().then_some(first)
}

fn without_elision(word: &str) -> Option<&str> {
    let (prefix, rest) = word.split_once('\'')?;
    matches!(prefix, "c" | "d" | "j" | "l" | "m" | "n" | "qu" | "s" | "t").then_some(rest)
}

pub(crate) fn word_index(text: &str) -> Vec<u64> {
    let mut keys = Vec::new();
    for (_, word) in words(text) {
        let normalized = normalize(word);
        keys.push(word_key(&normalized));
        if let Some(rest) = without_elision(&normalized) {
            keys.push(word_key(rest));
        }
    }
    keys.sort_unstable();
    keys.dedup();
    keys
}

pub(crate) fn vocabulary_key(word: &str) -> u64 {
    word_key(&normalize(word))
}

fn word_key(normalized: &str) -> u64 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(normalized);
    u64::from_be_bytes(digest[..8].try_into().unwrap())
}

fn normalize(word: &str) -> String {
    let word = word
        .replace(['\u{2019}', '\u{02bc}', '\u{ff07}'], "'")
        .replace(['\u{2010}', '\u{2011}'], "-");
    glib::normalize(glib::casefold(word), glib::NormalizeMode::DefaultCompose).into()
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    !a.is_empty() && a.start < b.end && b.start < a.end
}

fn affects_word(edit: &Edit, word: &Range<usize>) -> bool {
    if !edit.range.is_empty() {
        return overlaps(&edit.range, word);
    }
    let at = edit.range.start;
    let word_char = |ch: char| ch.is_alphanumeric() || matches!(ch, '\'' | '’' | '-');
    (word.start < at && at < word.end)
        || (at == word.start && edit.replacement.chars().next_back().is_some_and(word_char))
        || (at == word.end && edit.replacement.chars().next().is_some_and(word_char))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filtered(input: &str, answer: &str, saved: &[&str]) -> Correction {
        let mut vocabulary = Vocabulary::default();
        for word in saved {
            vocabulary.insert(validate_word(word).unwrap());
        }
        vocabulary.filter(Correction {
            original: input.into(),
            corrected: answer.into(),
            edits: edits::find_edits(input, answer, &[]),
        })
    }

    #[test]
    fn english_keeps_custom_words_and_mid_sentence_names() {
        let result = filtered(
            "Thier stayed with Alixe near snazzle and saw teh dog.",
            "They stayed with Alice near snazzy and saw the dog.",
            &["Snazzle"],
        );
        assert_eq!(
            result.corrected,
            "They stayed with Alixe near snazzle and saw the dog."
        );
        assert_eq!(result.edits.len(), 2);
    }

    #[test]
    fn french_keeps_accents_elisions_and_names_after_an_abbreviation() {
        let result = filtered(
            "Les charfants de M. Évrard visitent l’Élysée. « Iils voie un chien. »",
            "Les enfants de M. Évariste visitent l’Église. « Ils voient un chien. »",
            &["charfants", "Élysée"],
        );
        assert_eq!(
            result.corrected,
            "Les charfants de M. Évrard visitent l’Élysée. « Ils voient un chien. »"
        );
    }

    #[test]
    fn keeps_caps_within_names_but_allows_correction_at_each_sentence_start() {
        let result = filtered(
            "Thier saw iPhne! « J’étair triste. »\n\nErors happen.",
            "They saw iPhone! « J’étais triste. »\n\nErrors happen.",
            &[],
        );
        assert_eq!(
            result.corrected,
            "They saw iPhne! « J’étais triste. »\n\nErrors happen."
        );
    }

    #[test]
    fn protects_whole_compounds_without_matching_substrings_or_swallowing_punctuation() {
        let result = filtered(
            "Super-florp saw floopy. I met Alixe",
            "Super-flop saw floppy. I met Alice!",
            &["Super‑florp"],
        );
        assert_eq!(result.corrected, "Super-florp saw floppy. I met Alixe!");
    }

    #[test]
    fn english_drops_space_deletions_but_keeps_real_word_removals() {
        let result = filtered("I am am here  today.", "I am here today.", &[]);
        assert_eq!(result.corrected, "I am here  today.");
        assert_eq!(result.edits.len(), 1);
        assert!(result.original[result.edits[0].range.clone()].contains("am"));
    }

    #[test]
    fn french_preserves_spaces_before_guillemets_alongside_a_spelling_edit() {
        for space in [" ", "\u{a0}", "\u{202f}"] {
            let original = format!("« Il a fautt{space}»");
            let result = filtered(&original, "« Il a faute»", &[]);
            assert_eq!(result.corrected, format!("« Il a faute{space}»"));
            assert_eq!(result.edits.len(), 1);
        }
    }

    #[test]
    fn persists_and_removes_equivalent_spellings() {
        let mut vocabulary = Vocabulary::default();
        vocabulary.insert(validate_word("  Étoil’Elle  ").unwrap());
        vocabulary.insert(validate_word("étoil'elle").unwrap());
        assert_eq!(vocabulary.entries().collect::<Vec<_>>(), ["Étoil’Elle"]);
        let mut loaded: Vocabulary =
            serde_json::from_slice(&serde_json::to_vec(&vocabulary).unwrap()).unwrap();
        assert!(loaded.contains("étoil'elle"));
        loaded.remove("ÉTOIL'ELLE");
        assert_eq!(loaded.entries().count(), 0);
        for invalid in ["", "deux mots", "123", "test\nwords"] {
            assert!(validate_word(invalid).is_err());
        }
    }
}
