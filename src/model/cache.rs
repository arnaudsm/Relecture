use crate::vocabulary::word_index;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const CAPACITY: usize = 16_000_000;
const MAX_AGE: u64 = 30 * 24 * 60 * 60;

#[derive(Deserialize, Serialize)]
pub(super) struct Entry {
    created: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    corrected: Option<String>,
    // Older entries have no source-word index and cannot be purged selectively.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    words: Option<Vec<u64>>,
}

impl Entry {
    pub(super) fn new(original: &str, corrected: &str, created: u64) -> Self {
        Self {
            created,
            corrected: (corrected != original).then(|| corrected.to_owned()),
            words: Some(word_index(original)),
        }
    }

    pub(super) fn answer<'a>(&'a self, sentence: &'a str) -> &'a str {
        self.corrected.as_deref().unwrap_or(sentence)
    }

    fn unaffected_by(&self, word: u64) -> bool {
        self.words
            .as_ref()
            .is_some_and(|words| !words.contains(&word))
    }

    fn is_fresh(&self, now: u64) -> bool {
        now.checked_sub(self.created)
            .is_some_and(|age| age < MAX_AGE)
    }
}

pub(super) struct SentenceCache {
    path: PathBuf,
    namespace: [u8; 32],
    capacity: usize,
    entries: HashMap<String, Entry>,
    next_expiry: Option<u64>,
}

impl SentenceCache {
    pub(super) fn open(path: PathBuf, namespace: [u8; 32], capacity: usize) -> Self {
        let entries = read_snapshot(&path, capacity).unwrap_or_default();
        let next_expiry = next_expiry(&entries);
        Self {
            path,
            namespace,
            capacity,
            entries,
            next_expiry,
        }
    }

    pub(super) fn key(&self, sentence: &str) -> String {
        let mut digest = Sha256::new();
        digest.update(self.namespace);
        digest.update(sentence.as_bytes());
        format!("{:x}", digest.finalize())
    }

    pub(super) fn get<'a>(&'a self, key: &str, sentence: &'a str, now: u64) -> Option<&'a str> {
        self.entries
            .get(key)
            .filter(|entry| entry.is_fresh(now))
            .map(|entry| entry.answer(sentence))
    }

    pub(super) fn finish_review(&mut self, fresh: HashMap<String, Entry>, now: u64) {
        if fresh.is_empty() && self.next_expiry.is_none_or(|expiry| expiry > now) {
            return;
        }

        // A separate lock file also serializes writers from different processes.
        // Plain readers always see one complete snapshot via the atomic replacement.
        let lock = self.lock().ok();
        let mut entries = if lock.is_some() {
            read_snapshot(&self.path, self.capacity).unwrap_or_default()
        } else {
            std::mem::take(&mut self.entries)
        };
        for (key, entry) in fresh {
            if entries
                .get(&key)
                .is_none_or(|old| entry.created >= old.created)
            {
                entries.insert(key, entry);
            }
        }
        entries.retain(|_, entry| entry.is_fresh(now));
        let (bytes, retained) = pack(entries, self.capacity);
        self.next_expiry = next_expiry(&retained);
        self.entries = retained;
        if let Some(_lock) = lock {
            // A cache write failure must never turn a valid correction into an error.
            let _ = write_snapshot(&self.path, &bytes);
        }
    }

    fn lock(&self) -> io::Result<File> {
        lock_snapshot(&self.path)
    }

    pub(super) fn clear(&mut self) -> io::Result<()> {
        clear_snapshot(&self.path)?;
        self.entries.clear();
        self.next_expiry = None;
        Ok(())
    }

    pub(super) fn invalidate_word(&mut self, word: u64) -> io::Result<()> {
        self.entries.retain(|_, entry| entry.unaffected_by(word));
        self.next_expiry = next_expiry(&self.entries);
        invalidate_snapshot(&self.path, self.capacity, word)
    }
}

pub(super) fn invalidate_snapshot(path: &Path, capacity: usize, word: u64) -> io::Result<()> {
    let _lock = lock_snapshot(path)?;
    if let Some(mut entries) = read_snapshot(path, capacity) {
        let previous_count = entries.len();
        entries.retain(|_, entry| entry.unaffected_by(word));
        if previous_count != entries.len() {
            let (bytes, _) = pack(entries, capacity);
            write_snapshot(path, &bytes)?;
        }
    }
    Ok(())
}

fn write_snapshot(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(snapshot_folder(path))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

pub(super) fn clear_snapshot(path: &Path) -> io::Result<()> {
    let _lock = lock_snapshot(path)?;
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn lock_snapshot(path: &Path) -> io::Result<File> {
    fs::create_dir_all(snapshot_folder(path))?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn snapshot_folder(path: &Path) -> &Path {
    path.parent().unwrap_or_else(|| Path::new("."))
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn next_expiry(entries: &HashMap<String, Entry>) -> Option<u64> {
    entries
        .values()
        .map(|entry| entry.created.saturating_add(MAX_AGE))
        .min()
}

fn read_snapshot(path: &Path, capacity: usize) -> Option<HashMap<String, Entry>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(capacity as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > capacity {
        return None;
    }
    let entries: Vec<(String, Entry)> = serde_json::from_slice(&bytes).ok()?;
    Some(
        entries
            .into_iter()
            .filter(|(key, entry)| {
                key.len() == 64
                    && key.bytes().all(|byte| byte.is_ascii_hexdigit())
                    && entry
                        .corrected
                        .as_ref()
                        .is_none_or(|answer| !answer.trim().is_empty() && !answer.contains('\0'))
            })
            .collect(),
    )
}

fn pack(entries: HashMap<String, Entry>, capacity: usize) -> (Vec<u8>, HashMap<String, Entry>) {
    let mut ranked: Vec<_> = entries.into_iter().collect();
    ranked.sort_unstable_by(|a, b| (Reverse(a.1.created), &a.0).cmp(&(Reverse(b.1.created), &b.0)));
    let mut bytes = vec![b'['];
    let mut retained = HashMap::new();
    for (key, entry) in ranked {
        let Ok(encoded) = serde_json::to_vec(&(&key, &entry)) else {
            continue;
        };
        let comma = usize::from(!retained.is_empty());
        if bytes.len() + comma + encoded.len() + 1 > capacity {
            continue;
        }
        if comma != 0 {
            bytes.push(b',');
        }
        bytes.extend(encoded);
        retained.insert(key, entry);
    }
    bytes.push(b']');
    (bytes, retained)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};

    fn write_entry(cache: &mut SentenceCache, sentence: &str, corrected: &str, at: u64) {
        cache.finish_review(
            HashMap::from([(cache.key(sentence), Entry::new(sentence, corrected, at))]),
            at,
        );
    }

    #[test]
    fn first_targeted_invalidation_removes_only_matching_or_unindexed_entries() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let mut cache = SentenceCache::open(path.clone(), [1; 32], CAPACITY);
        let old = "Old cache entry.";
        let old_key = cache.key(old);
        fs::write(&path, format!(r#"[["{old_key}",{{"created":1}}]]"#)).unwrap();
        write_entry(&mut cache, "Elle a le seume.", "Elle a le seum.", 2);
        write_entry(&mut cache, "Word boundaries.", "Word boundaries.", 2);
        assert!(cache.get(&old_key, old, 2).is_some());
        // Also works before the engine has opened its cache.
        invalidate_snapshot(&path, CAPACITY, crate::vocabulary::vocabulary_key("SEUME")).unwrap();
        let cache = SentenceCache::open(path, [1; 32], CAPACITY);
        assert!(cache.get(&old_key, old, 2).is_none());
        assert!(
            cache
                .get(&cache.key("Elle a le seume."), "Elle a le seume.", 2)
                .is_none()
        );
        assert!(
            cache
                .get(&cache.key("Word boundaries."), "Word boundaries.", 2)
                .is_some()
        );
    }

    #[test]
    fn hits_expire_after_30_days_and_are_removed_from_disk() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let mut cache = SentenceCache::open(path.clone(), [1; 32], CAPACITY);
        write_entry(&mut cache, "A sentnce.", "A sentence.", 500);
        let key = cache.key("A sentnce.");
        let mut reopened = SentenceCache::open(path.clone(), [1; 32], CAPACITY);
        assert_eq!(
            reopened.get(&key, "A sentnce.", 500 + MAX_AGE - 1),
            Some("A sentence.")
        );
        assert_eq!(reopened.get(&key, "A sentnce.", 500 + MAX_AGE), None);
        reopened.finish_review(HashMap::new(), 500 + MAX_AGE);
        assert_eq!(fs::read(path).unwrap(), b"[]");
    }

    #[test]
    fn disk_capacity_evicts_old_entries_and_accounts_for_escaped_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let mut cache = SentenceCache::open(path.clone(), [2; 32], 195);
        write_entry(&mut cache, "Old.", "Correction précédente.", 10);
        write_entry(
            &mut cache,
            "New.",
            "Correction avec des \"guillemets\".",
            11,
        );
        assert!(fs::metadata(&path).unwrap().len() <= 195);
        let reopened = SentenceCache::open(path, [2; 32], 195);
        assert_eq!(reopened.get(&reopened.key("Old."), "Old.", 11), None);
        assert_eq!(
            reopened.get(&reopened.key("New."), "New.", 11),
            Some("Correction avec des \"guillemets\".")
        );
    }

    #[test]
    fn merges_concurrent_writes_and_separates_model_namespaces() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let barrier = Barrier::new(2);
        thread::scope(|scope| {
            for sentence in ["One.", "Two."] {
                let path = path.clone();
                let barrier = &barrier;
                scope.spawn(move || {
                    let mut cache = SentenceCache::open(path, [3; 32], CAPACITY);
                    barrier.wait();
                    write_entry(&mut cache, sentence, sentence, 20);
                });
            }
        });
        let reopened = SentenceCache::open(path.clone(), [3; 32], CAPACITY);
        let other_model = SentenceCache::open(path, [4; 32], CAPACITY);
        for sentence in ["One.", "Two."] {
            assert_eq!(
                reopened.get(&reopened.key(sentence), sentence, 20),
                Some(sentence)
            );
            assert_eq!(
                other_model.get(&other_model.key(sentence), sentence, 20),
                None
            );
        }
    }

    #[test]
    fn recovers_from_corrupt_files_and_keeps_a_memory_cache_if_disk_is_unwritable() {
        let directory = tempfile::tempdir().unwrap();
        let corrupt = directory.path().join("corrupt.json");
        fs::write(&corrupt, b"broken json").unwrap();
        let mut cache = SentenceCache::open(corrupt.clone(), [5; 32], CAPACITY);
        assert!(cache.get(&cache.key("Ok."), "Ok.", 20).is_none());
        write_entry(&mut cache, "Ok.", "Okay.", 20);
        let reopened = SentenceCache::open(corrupt.clone(), [5; 32], CAPACITY);
        assert_eq!(reopened.get(&reopened.key("Ok."), "Ok.", 21), Some("Okay."));
        let mut unwritable = SentenceCache::open(corrupt.join("cache.json"), [5; 32], CAPACITY);
        write_entry(&mut unwritable, "Ok.", "Okay.", 20);
        assert_eq!(
            unwritable.get(&unwritable.key("Ok."), "Ok.", 21),
            Some("Okay.")
        );
    }
}
