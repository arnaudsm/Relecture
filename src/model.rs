mod cache;
mod download;

use crate::{
    config::{self, Compute, Config, Settings},
    edits::{self, Correction},
    vocabulary::vocabulary_key,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use cache::{Entry, SentenceCache};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    net::TcpListener,
    ops::Range,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tokio::sync::watch;

pub use download::{
    DownloadProgress, download, download_on_demand, download_with_progress, local_model_size,
    locally_present,
};
pub const DISPLAY_NAME: &str = "Relecture-V1-2B";
pub const MODEL_MISSING: &str = "Download Relecture-V1-2B in Settings.";
const MODEL: &str = "relecture-v1-2b";
const PROMPT_JSON: &str = include_str!("../assets/prompt.json");

#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

fn runner_path() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    return Ok(config::linux_prefix().join("lib/relecture/lib/ollama/llama-server"));
    #[cfg(target_os = "windows")]
    return Ok(config::bundled_dir()?.join("engine/lib/ollama/llama-server.exe"));
}

fn runner_command(compute: Compute) -> Result<Command> {
    let path = runner_path()?;
    let folder = path.parent().context("Missing engine directory")?;
    let mut command = Command::new(&path);
    #[cfg(target_os = "linux")]
    {
        let inherited = std::env::var_os("LD_LIBRARY_PATH");
        let paths = std::iter::once(folder.to_path_buf()).chain(
            inherited
                .as_deref()
                .into_iter()
                .flat_map(std::env::split_paths),
        );
        command.env("LD_LIBRARY_PATH", std::env::join_paths(paths)?);
    }
    if compute == Compute::Cpu {
        command.env_remove("GGML_BACKEND_PATH");
        command.env("GGML_VK_VISIBLE_DEVICES", "-1");
        command.env("CUDA_VISIBLE_DEVICES", "-1");
        command.env("ROCR_VISIBLE_DEVICES", "-1");
    } else {
        #[cfg(target_os = "linux")]
        let vulkan = folder.join("vulkan/libggml-vulkan.so");
        #[cfg(target_os = "windows")]
        let vulkan = folder.join("vulkan/ggml-vulkan.dll");
        if vulkan.is_file() {
            command.env("GGML_BACKEND_PATH", vulkan);
        }
        if compute == Compute::Intel {
            let index = intel_vulkan_index()?.context("No Intel iGPU is visible to the engine")?;
            command.env("GGML_VK_VISIBLE_DEVICES", index.to_string());
        }
    }
    #[cfg(target_os = "windows")]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    Ok(command)
}

fn gpu_device(compute: Compute) -> Result<Option<String>> {
    if compute == Compute::Cpu {
        return Ok(None);
    }
    let output = runner_command(compute)?
        .arg("--list-devices")
        .output()
        .context("Detecting GPU devices")?;
    ensure!(
        output.status.success(),
        "The engine could not detect GPU devices."
    );
    let devices = String::from_utf8_lossy(&output.stdout);
    let device = devices.lines().find_map(|line| {
        let (name, description) = line.trim().split_once(':')?;
        let name = name.trim();
        if !(name.starts_with("Vulkan") || name.starts_with("CUDA"))
            || (compute == Compute::Intel && !description.contains("Intel"))
        {
            return None;
        }
        Some(name.to_string())
    });
    if device.is_none() && compute != Compute::Auto {
        bail!("The selected GPU is unavailable. Select Automatic or check the GPU driver.");
    }
    Ok(device)
}
fn intel_vulkan_index() -> Result<Option<usize>> {
    // The loader and its ICDs come from the Flatpak graphics extensions.
    let entry = unsafe { ash::Entry::load() }.context("Vulkan loader not found")?;
    let application = ash::vk::ApplicationInfo::default().api_version(ash::vk::API_VERSION_1_2);
    let create = ash::vk::InstanceCreateInfo::default().application_info(&application);
    let instance =
        unsafe { entry.create_instance(&create, None) }.context("Vulkan is unavailable")?;
    let devices = unsafe { instance.enumerate_physical_devices() };
    let index = devices.as_ref().ok().and_then(|devices| {
        devices.iter().position(|device| {
            let props = unsafe { instance.get_physical_device_properties(*device) };
            props.vendor_id == 0x8086
                && props.device_type == ash::vk::PhysicalDeviceType::INTEGRATED_GPU
        })
    });
    unsafe { instance.destroy_instance(None) };
    Ok(index)
}

#[derive(Deserialize)]
struct Prompt {
    universal: String,
    schema: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    corrected: String,
}

fn decode_answer(output: &Value) -> Result<Answer> {
    let choice = &output["choices"][0];
    let message = &choice["message"];
    ensure!(
        message["reasoning_content"]
            .as_str()
            .is_none_or(|value| value.trim().is_empty()),
        "The engine returned reasoning even though it was disabled."
    );
    ensure!(
        choice["finish_reason"] == "stop",
        "The correction did not finish. Try a shorter selection."
    );
    let content = message["content"]
        .as_str()
        .ok_or_else(|| anyhow!("The model returned an empty response."))?;
    let answer: Answer = serde_json::from_str(content)
        .map_err(|_| anyhow!("The model did not return the expected correction JSON."))?;
    ensure!(
        !answer.corrected.trim().is_empty() && !answer.corrected.contains('\0'),
        "The suggested correction is empty or invalid."
    );
    Ok(answer)
}

struct Backend {
    compute: Compute,
    threads: usize,
    gpu: Option<String>,
    url: String,
    authorization: String,
    child: Child,
    http: ureq::Agent,
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Backend {
    fn start(settings: &Config) -> Result<Self> {
        let gpu = match gpu_device(settings.compute) {
            Ok(device) => device,
            Err(_) if settings.compute == Compute::Auto => None,
            Err(error) => return Err(error),
        };
        match Self::spawn(settings, gpu.as_deref()) {
            Err(_) if settings.compute == Compute::Auto && gpu.is_some() => {
                Self::spawn(settings, None)
            }
            result => result,
        }
    }

    fn spawn(settings: &Config, gpu: Option<&str>) -> Result<Self> {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let url = format!("http://127.0.0.1:{port}");
        let mut key = [0; 16];
        getrandom::fill(&mut key).context("Generating the local engine key")?;
        let key = format!("{:032x}", u128::from_be_bytes(key));
        let path = config::data_dir();
        fs::create_dir_all(&path)?;
        let log = File::create(path.join("runtime.log"))?;
        let mut command = runner_command(if gpu.is_some() {
            settings.compute
        } else {
            Compute::Cpu
        })?;
        let threads = settings.threads.to_string();
        command
            .env("LLAMA_API_KEY", &key)
            .arg("--model")
            .arg(download::base_path())
            .arg("--lora")
            .arg(download::adapter_path()?)
            .args([
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--device",
                gpu.unwrap_or("none"),
                "-ngl",
                if gpu.is_some() { "99" } else { "0" },
                "-t",
                &threads,
                "-tb",
                &threads,
                "-np",
                "1",
                "-c",
                "2048",
                "--alias",
                MODEL,
                "--flash-attn",
                "on",
                "--jinja",
                "--reasoning",
                "off",
                "--reasoning-format",
                "none",
                "--reasoning-budget",
                "0",
                "--spec-type",
                "ngram-simple",
                "--spec-ngram-simple-size-n",
                "4",
                "--spec-ngram-simple-size-m",
                "18",
                "--no-ui",
                "--cors-origins",
                "localhost",
                "--no-cors-credentials",
                "--offline",
            ])
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        #[cfg(target_os = "linux")]
        unsafe {
            // Stop the child if the Flatpak process ends during inference.
            let parent = std::process::id();
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::other("Relecture has stopped"));
                }
                Ok(())
            });
        }
        let http: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_connect(Some(Duration::from_secs(2)))
            .timeout_recv_response(Some(Duration::from_secs(300)))
            .build()
            .into();
        let mut instance = Self {
            compute: settings.compute,
            threads: settings.threads,
            gpu: gpu.map(str::to_owned),
            url,
            authorization: format!("Bearer {key}"),
            child: command.spawn().context("Starting the local engine")?,
            http,
        };
        let limit = Instant::now() + Duration::from_secs(30);
        loop {
            if instance.child.try_wait()?.is_some() {
                bail!(
                    "The local engine has stopped. Log: {}",
                    path.join("runtime.log").display()
                );
            }
            if instance
                .http
                .get(format!("{}/health", instance.url))
                .header("Authorization", &instance.authorization)
                .call()
                .is_ok()
            {
                return Ok(instance);
            }
            ensure!(
                Instant::now() < limit,
                "The local engine is not responding."
            );
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn correct(&self, paragraph: &str, prompt: &Prompt) -> Result<Answer> {
        let output = self
            .http
            .post(format!("{}/v1/chat/completions", self.url))
            .header("Authorization", &self.authorization)
            .send_json(json!({
                "model": MODEL, "stream": false, "temperature": 0, "max_tokens": 512,
                "reasoning_format": "none", "reasoning_budget": 0,
                "chat_template_kwargs": {"enable_thinking": false},
                "response_format": {"type": "json_schema", "json_schema": {
                    "name": "proofreading", "strict": true, "schema": prompt.schema
                }},
                "messages": [
                    {"role":"system","content":prompt.universal},
                    {"role":"user","content":paragraph}
                ],
            }))
            .context("The local engine did not return a correction")?
            .body_mut()
            .read_json()?;
        decode_answer(&output)
    }

    fn device(&self) -> String {
        match &self.gpu {
            Some(_) if self.compute == Compute::Intel => "Intel iGPU · Vulkan".into(),
            Some(name) if name.starts_with("Vulkan") => "GPU · Vulkan".into(),
            Some(_) => "GPU · CUDA".into(),
            None => format!("CPU · {} threads", self.threads),
        }
    }
}

#[derive(Clone, Default)]
pub struct CorrectionCache(Arc<Mutex<CacheState>>);

#[derive(Default)]
struct CacheState {
    sentences: Option<SentenceCache>,
    revision: u64,
}

impl CorrectionCache {
    pub fn learn_word(&self, settings: &Settings, word: &str) -> Result<bool> {
        let mut state = self.0.lock().unwrap();
        if !settings.add_vocabulary_word(word)? {
            return Ok(false);
        }
        // An inference that was already running must not put its old entries back.
        state.revision += 1;
        let key = vocabulary_key(word.trim());
        let purged = match state.sentences.as_mut() {
            Some(cache) => cache.invalidate_word(key),
            None => cache::invalidate_snapshot(&cache_path(), cache::CAPACITY, key),
        };
        if let Err(error) = purged {
            eprintln!("Could not invalidate the persisted sentence cache: {error}");
        }
        Ok(true)
    }

    fn revision(&self) -> u64 {
        self.0.lock().unwrap().revision
    }

    fn lookup(&self, sentence: &str, now: u64) -> Option<(String, Option<String>)> {
        let state = self.0.lock().unwrap();
        let cache = state.sentences.as_ref()?;
        let key = cache.key(sentence);
        let hit = cache.get(&key, sentence, now).map(str::to_owned);
        Some((key, hit))
    }

    fn finish_review(&self, revision: u64, fresh: HashMap<String, Entry>, now: u64) {
        let mut state = self.0.lock().unwrap();
        if state.revision == revision
            && let Some(cache) = state.sentences.as_mut()
        {
            cache.finish_review(fresh, now);
        }
    }

    #[cfg(test)]
    fn with_snapshot(sentences: SentenceCache) -> Self {
        Self(Arc::new(Mutex::new(CacheState {
            sentences: Some(sentences),
            revision: 0,
        })))
    }
}

#[derive(Default)]
pub struct Engine {
    backend: Option<Backend>,
    last_used: watch::Sender<Option<Instant>>,
    cache: CorrectionCache,
    cache_sentences: bool,
}

impl Engine {
    pub fn with_sentence_cache() -> Self {
        Self {
            cache_sentences: true,
            ..Self::default()
        }
    }

    pub fn correction_cache(&self) -> CorrectionCache {
        self.cache.clone()
    }

    pub fn clear_cache(&mut self) -> Result<()> {
        let mut state = self.cache.0.lock().unwrap();
        state.revision += 1;
        match state.sentences.as_mut() {
            Some(cache) => cache.clear(),
            None => cache::clear_snapshot(&cache_path()),
        }
        .context("Clearing the correction cache")
    }

    pub fn delete_local_model(&mut self) -> Result<()> {
        // Release the model before unlinking it, including on Windows.
        self.backend.take();
        self.last_used.send_replace(None);
        download::delete_local_model()
    }

    pub fn preload(&mut self, settings: &Config) -> Result<()> {
        ensure!(locally_present(), "{MODEL_MISSING}");
        let result = Self::backend(&mut self.backend, settings).map(|_| ());
        self.record_backend_use();
        result
    }

    pub fn backend_activity(&self) -> watch::Receiver<Option<Instant>> {
        self.last_used.subscribe()
    }

    pub fn idle_deadline(
        last_used: Option<Instant>,
        settings_closed_since: Option<Instant>,
        unload_after: Option<Duration>,
    ) -> Option<Instant> {
        let idle_since = last_used?.max(settings_closed_since?);
        Some(idle_since + unload_after?)
    }

    pub fn unload_if_idle(
        &mut self,
        settings_closed_since: Option<Instant>,
        unload_after: Option<Duration>,
    ) {
        let last_used = *self.last_used.borrow();
        if Self::idle_deadline(last_used, settings_closed_since, unload_after)
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.backend.take();
            self.last_used.send_replace(None);
        }
    }

    fn record_backend_use(&self) {
        self.last_used
            .send_replace(self.backend.as_ref().map(|_| Instant::now()));
    }

    fn backend<'a>(slot: &'a mut Option<Backend>, settings: &Config) -> Result<&'a mut Backend> {
        let restart = match slot.as_mut() {
            Some(engine) => {
                engine.compute != settings.compute
                    || engine.threads != settings.threads
                    || engine.child.try_wait()?.is_some()
            }
            None => true,
        };
        if restart {
            slot.take();
            *slot = Some(Backend::start(settings)?);
        }
        slot.as_mut().context("The local engine is unavailable")
    }

    pub fn correct(&mut self, input: String, settings: &Config) -> Result<(Correction, String)> {
        ensure!(
            input.len() <= edits::MAX_SELECTION,
            "The selection exceeds the 16 KB limit."
        );
        ensure!(!input.contains('\0'), "The text contains a null character.");
        ensure!(locally_present(), "{MODEL_MISSING}");
        let ranges = if self.cache_sentences {
            edits::sentences(&input)
        } else {
            edits::paragraphs(&input)
        };
        ensure!(!ranges.is_empty(), "There is no text to review.");
        let prompt: Prompt = serde_json::from_str(PROMPT_JSON)?;
        let use_cache = self.cache_sentences;
        if use_cache {
            let mut state = self.cache.0.lock().unwrap();
            if state.sentences.is_none() {
                state.sentences = open_cache().ok();
            }
        }
        let mut device = None;
        let mut used_backend = false;
        let Self { backend, cache, .. } = self;
        let result = review_sentences(
            input,
            &ranges,
            use_cache.then_some(&*cache),
            cache::now(),
            |sentence| {
                used_backend = true;
                let engine = Self::backend(backend, settings)?;
                let answer = engine.correct(sentence, &prompt)?;
                if device.is_none() {
                    device = Some(engine.device());
                }
                Ok(answer.corrected)
            },
        );
        if used_backend {
            self.record_backend_use();
        }
        Ok((result?, device.unwrap_or_else(|| "Cache".into())))
    }
}

fn open_cache() -> Result<SentenceCache> {
    let mut fingerprint = Sha256::new();
    // Bump this version if the inference parameters change.
    fingerprint.update(b"sentence-review-v1\0");
    fingerprint.update(MODEL);
    fingerprint.update(download::BASE_SHA256);
    fingerprint.update(PROMPT_JSON);
    io::copy(
        &mut File::open(download::adapter_path()?)?,
        &mut fingerprint,
    )?;
    Ok(SentenceCache::open(
        cache_path(),
        fingerprint.finalize().into(),
        cache::CAPACITY,
    ))
}

fn cache_path() -> PathBuf {
    gtk::glib::user_cache_dir()
        .join(config::ID)
        .join("sentence-corrections.json")
}

fn review_sentences(
    input: String,
    ranges: &[Range<usize>],
    cache: Option<&CorrectionCache>,
    now: u64,
    mut correct: impl FnMut(&str) -> Result<String>,
) -> Result<Correction> {
    let revision = cache.map(CorrectionCache::revision);
    let mut fresh: HashMap<String, Entry> = HashMap::new();
    let result = (|| {
        let mut all_edits = Vec::new();
        let mut corrected = String::new();
        let mut cursor = 0;
        for range in ranges {
            let sentence = &input[range.clone()];
            let (key, cached) = cache
                .and_then(|cache| cache.lookup(sentence, now))
                .map_or((None, None), |(key, hit)| (Some(key), hit));
            let cached = key
                .as_ref()
                .and_then(|key| fresh.get(key))
                .map(|entry| entry.answer(sentence).to_owned())
                .or(cached);
            let answer = match cached {
                Some(answer) => answer,
                None => {
                    let answer = correct(sentence)?;
                    if let Some(key) = key {
                        fresh.insert(key, Entry::new(sentence, &answer, now));
                    }
                    answer
                }
            };
            corrected.push_str(&input[cursor..range.start]);
            corrected.push_str(&answer);
            cursor = range.end;
            all_edits.extend(edits::find_edits(sentence, &answer, &[]).into_iter().map(
                |mut edit| {
                    edit.range.start += range.start;
                    edit.range.end += range.start;
                    edit
                },
            ));
        }
        corrected.push_str(&input[cursor..]);
        Ok(Correction {
            original: input,
            corrected,
            edits: all_edits,
        })
    })();
    if let (Some(cache), Some(revision)) = (cache, revision) {
        // Keep successful sentences even if a later call in this review fails.
        cache.finish_review(revision, fresh, now);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learning_a_word_evicts_its_sentences_on_disk_and_in_memory() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let settings = Settings::load_from(directory.path().join("settings.json"));
        let cache = CorrectionCache::with_snapshot(SentenceCache::open(
            path.clone(),
            [2; 32],
            cache::CAPACITY,
        ));
        let original =
            "Elle a trop le seume. Il garde l’Âstré. Le seument est là. Une faute mineure.";
        let ranges = edits::sentences(original);
        let check = |sentence: &str| Ok(sentence.replace("seume.", "seum."));
        review_sentences(original.into(), &ranges, Some(&cache), 5, check).unwrap();

        assert!(cache.learn_word(&settings, "Seume").unwrap());
        assert!(cache.learn_word(&settings, "âstré").unwrap());
        assert!(!cache.learn_word(&settings, "SEUME").unwrap());

        let reopened = SentenceCache::open(path, [2; 32], cache::CAPACITY);
        for (sentence, cached) in [
            ("Elle a trop le seume.", false),
            ("Il garde l’Âstré.", false),
            ("Le seument est là.", true),
            ("Une faute mineure.", true),
        ] {
            assert_eq!(
                cache.lookup(sentence, 6).unwrap().1.is_some(),
                cached,
                "{sentence}"
            );
            assert_eq!(
                reopened.get(&reopened.key(sentence), sentence, 6).is_some(),
                cached,
                "{sentence}"
            );
        }
        let mut checked = Vec::new();
        let reviewed = review_sentences(original.into(), &ranges, Some(&cache), 7, |sentence| {
            checked.push(sentence.to_owned());
            check(sentence)
        })
        .unwrap();
        assert_eq!(checked, ["Elle a trop le seume.", "Il garde l’Âstré."]);
        assert_eq!(
            settings.current().vocabulary.filter(reviewed).corrected,
            original
        );
    }

    #[test]
    fn review_in_flight_cannot_repopulate_the_cache_after_learning() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let settings = Settings::load_from(directory.path().join("settings.json"));
        let cache =
            CorrectionCache::with_snapshot(SentenceCache::open(path, [7; 32], cache::CAPACITY));
        let text = "Elle a trop le seume.";
        review_sentences(
            text.into(),
            &edits::sentences(text),
            Some(&cache),
            5,
            |_| {
                cache.learn_word(&settings, "seume").unwrap();
                Ok("Elle a trop le seum.".into())
            },
        )
        .unwrap();
        assert_eq!(cache.lookup(text, 6).unwrap().1, None);
    }

    #[test]
    fn idle_deadline_starts_after_both_settings_close_and_inference_finish() {
        use config::ModelIdleTimeout::{FiveMinutes, Never, OneHour, TenMinutes};

        let early = Instant::now();
        let late = early + Duration::from_secs(120);
        for (choice, seconds) in [(FiveMinutes, 300), (TenMinutes, 600), (OneHour, 3600)] {
            let delay = choice.duration();
            let expected = Some(late + Duration::from_secs(seconds));
            assert_eq!(
                Engine::idle_deadline(Some(early), Some(late), delay),
                expected
            );
            assert_eq!(
                Engine::idle_deadline(Some(late), Some(early), delay),
                expected
            );
            assert_eq!(Engine::idle_deadline(Some(early), None, delay), None);
            assert_eq!(Engine::idle_deadline(None, Some(early), delay), None);
        }
        assert_eq!(
            Engine::idle_deadline(Some(early), Some(late), Never.duration()),
            None
        );
    }

    #[test]
    fn clearing_the_engine_cache_removes_live_and_persisted_hits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let mut engine = Engine::with_sentence_cache();
        let mut cache = SentenceCache::open(path.clone(), [1; 32], cache::CAPACITY);
        let text = "Il conu.";
        let key = cache.key(text);
        cache.finish_review(
            HashMap::from([(key.clone(), Entry::new(text, "Il connu.", 1))]),
            1,
        );
        assert_eq!(cache.get(&key, text, 2), Some("Il connu."));
        assert!(path.is_file());
        engine.cache = CorrectionCache::with_snapshot(cache);

        engine.clear_cache().unwrap();
        assert_eq!(engine.cache.lookup(text, 2).unwrap().1, None);
        assert!(!path.exists());
        engine.clear_cache().unwrap();
    }

    #[test]
    fn reuses_unchanged_sentences_in_an_edited_document_and_preserves_utf8_offsets() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let cache = CorrectionCache::with_snapshot(SentenceCache::open(
            path.clone(),
            [1; 32],
            cache::CAPACITY,
        ));
        let original = "🐶 Il conu.  La suite est correcte!\r\n\r\n🐶 Il conu.";
        let mut requests = Vec::new();
        let first = review_sentences(
            original.into(),
            &edits::sentences(original),
            Some(&cache),
            5,
            |sentence| {
                requests.push(sentence.to_owned());
                Ok(sentence.replace("conu", "connu"))
            },
        )
        .unwrap();
        assert_eq!(requests, ["🐶 Il conu.", "La suite est correcte!"]);
        assert_eq!(first.corrected, original.replace("conu", "connu"));
        assert_eq!(first.edits.len(), 2);

        let reopened =
            CorrectionCache::with_snapshot(SentenceCache::open(path, [1; 32], cache::CAPACITY));
        let modified = "La suite est correcte!  Leur ami arive?  🐶 Il conu.";
        requests.clear();
        let second = review_sentences(
            modified.into(),
            &edits::sentences(modified),
            Some(&reopened),
            6,
            |sentence| {
                requests.push(sentence.to_owned());
                Ok(sentence.replace("arive", "arrive"))
            },
        )
        .unwrap();
        assert_eq!(requests, ["Leur ami arive?"]);
        assert_eq!(
            second.corrected,
            "La suite est correcte!  Leur ami arrive?  🐶 Il connu."
        );
        assert_eq!(
            second
                .edits
                .iter()
                .map(|edit| &modified[edit.range.clone()])
                .collect::<Vec<_>>(),
            ["arive", "conu"]
        );
        assert_eq!(
            edits::Draft::new(modified, &second.edits, &[true, true]).text,
            second.corrected
        );
    }

    #[test]
    fn retains_successful_sentences_when_the_next_inference_fails() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        let cache = CorrectionCache::with_snapshot(SentenceCache::open(
            path.clone(),
            [2; 32],
            cache::CAPACITY,
        ));
        let text = "They arive. Who knows?";
        let ranges = edits::sentences(text);
        let first = review_sentences(text.into(), &ranges, Some(&cache), 10, |sentence| {
            ensure!(!sentence.ends_with('?'), "Transient backend failure.");
            Ok("They arrive.".into())
        });
        assert!(first.is_err());
        let reopened =
            CorrectionCache::with_snapshot(SentenceCache::open(path, [2; 32], cache::CAPACITY));
        let second = review_sentences(text.into(), &ranges, Some(&reopened), 11, |sentence| {
            assert_eq!(sentence, "Who knows?");
            Ok(sentence.to_owned())
        })
        .unwrap();
        assert_eq!(second.corrected, "They arrive. Who knows?");
    }

    fn response(content: &str) -> Value {
        json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]})
    }

    #[test]
    fn uses_the_universal_prompt_and_text_only_schema() {
        let prompt: Prompt = serde_json::from_str(include_str!("../assets/prompt.json")).unwrap();
        assert!(
            prompt
                .universal
                .contains("Keep the original language and never translate.")
        );
        assert_eq!(prompt.schema["required"], json!(["corrected"]));
        assert_eq!(prompt.schema["additionalProperties"], false);
    }

    #[test]
    fn reads_valid_structured_corrections() {
        let answer = decode_answer(&response(r#"{"corrected":"The cat is here."}"#)).unwrap();
        assert_eq!(answer.corrected, "The cat is here.");
    }

    #[test]
    fn rejects_reasoning_truncated_and_invalid_corrections() {
        let mut output = response(r#"{"corrected":"The cat is here."}"#);
        output["choices"][0]["message"]["reasoning_content"] = json!("Thinking");
        assert!(decode_answer(&output).is_err());
        output["choices"][0]["message"]["reasoning_content"] = json!("");
        output["choices"][0]["finish_reason"] = json!("length");
        assert!(decode_answer(&output).is_err());
        for content in [
            "not JSON",
            r#"{"corrected":" "}"#,
            r#"{"corrected":"Text","extra":true}"#,
            r#"{"corrected":"Text","kinds":[]}"#,
        ] {
            assert!(decode_answer(&response(content)).is_err(), "{content}");
        }
    }
}
