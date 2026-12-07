use crate::vocabulary::{Vocabulary, validate_word};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

pub const ID: &str = "at.arnaud.Relecture";
pub const STORAGE_RESTART_REQUIRED: &str = "Restart Relecture to restore access to its data.";

pub fn is_flatpak() -> bool {
    cfg!(target_os = "linux") && Path::new("/.flatpak-info").is_file()
}

pub fn flatpak_storage_detached() -> bool {
    #[cfg(target_os = "linux")]
    if is_flatpak() {
        use std::os::unix::fs::MetadataExt;

        // A running sandbox keeps its bind mount even after the host directory
        // is deleted and recreated. An unlinked mount cannot be repaired with mkdir.
        let mount = gtk::glib::home_dir().join(".var/app").join(ID);
        return fs::metadata(mount).is_ok_and(|info| info.nlink() == 0);
    }
    false
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Compute {
    #[default]
    Auto,
    Cpu,
    Gpu,
    Intel,
}

impl Compute {
    pub const ALL: &'static [Self] = &[Self::Auto, Self::Cpu, Self::Gpu, Self::Intel];

    pub const LABELS: &'static [&'static str] =
        &["Automatic", "CPU", "GPU · Vulkan", "Intel iGPU · Vulkan"];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelIdleTimeout {
    #[default]
    FiveMinutes,
    TenMinutes,
    OneHour,
    Never,
}

impl ModelIdleTimeout {
    pub const ALL: [Self; 4] = [
        Self::FiveMinutes,
        Self::TenMinutes,
        Self::OneHour,
        Self::Never,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::FiveMinutes => "5 min",
            Self::TenMinutes => "10 min",
            Self::OneHour => "1 hour",
            Self::Never => "Never",
        }
    }

    pub fn duration(self) -> Option<Duration> {
        let minutes = match self {
            Self::FiveMinutes => 5,
            Self::TenMinutes => 10,
            Self::OneHour => 60,
            Self::Never => return None,
        };
        Some(Duration::from_secs(minutes * 60))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub compute: Compute,
    pub threads: usize,
    pub unload_model_after: ModelIdleTimeout,
    // None applies the default when the user first opens Settings.
    pub launch_at_startup: Option<bool>,
    pub vocabulary: Vocabulary,
    pub desktop_token: Option<String>,
    pub shortcut_configured: bool,
    #[cfg(target_os = "windows")]
    pub shortcut: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            compute: Compute::Auto,
            threads: cpu_thread_counts().0,
            unload_model_after: ModelIdleTimeout::default(),
            launch_at_startup: None,
            vocabulary: Vocabulary::default(),
            desktop_token: None,
            shortcut_configured: false,
            #[cfg(target_os = "windows")]
            shortcut: None,
        }
    }
}

fn cpu_thread_counts() -> (usize, usize) {
    static COUNTS: OnceLock<(usize, usize)> = OnceLock::new();
    *COUNTS.get_or_init(|| {
        thread_limits(
            physical_core_count(),
            std::thread::available_parallelism().ok().map(usize::from),
        )
    })
}

fn thread_limits(physical: Option<usize>, logical: Option<usize>) -> (usize, usize) {
    let default = physical.or(logical).unwrap_or(4);
    let maximum = logical.unwrap_or(default);
    (default.min(maximum), maximum)
}

pub fn max_threads() -> usize {
    cpu_thread_counts().1
}

#[cfg(target_os = "linux")]
fn physical_core_count() -> Option<usize> {
    parse_cpuinfo(&fs::read_to_string("/proc/cpuinfo").ok()?)
}

#[cfg(target_os = "linux")]
fn parse_cpuinfo(cpuinfo: &str) -> Option<usize> {
    let cores = cpuinfo
        .trim()
        .split("\n\n")
        .map(|processor| {
            let field = |key| {
                processor.lines().find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    (name.trim() == key).then(|| value.trim().parse::<u32>().ok())?
                })
            };
            Some((field("physical id")?, field("core id")?))
        })
        .collect::<Option<std::collections::HashSet<_>>>()?;
    Some(cores.len()).filter(|count| *count > 0)
}

#[cfg(target_os = "windows")]
fn physical_core_count() -> Option<usize> {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
    };

    let mut bytes = 0;
    unsafe {
        GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut bytes);
    }
    if bytes == 0 {
        return None;
    }
    // The Windows records are aligned and variable-length, with a two-word header.
    let mut buffer = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
    let capacity = bytes;
    if unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    } == 0
        || bytes > capacity
    {
        return None;
    }
    let mut records =
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), bytes as usize) };
    let mut cores = 0;
    while !records.is_empty() {
        let size = u32::from_ne_bytes(records.get(4..8)?.try_into().ok()?) as usize;
        if size < 8 {
            return None;
        }
        records = records.get(size..)?;
        cores += 1;
    }
    Some(cores).filter(|count| *count > 0)
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_prefix() -> &'static Path {
    Path::new(if is_flatpak() { "/app" } else { "/usr" })
}

pub fn bundled_dir() -> Result<PathBuf> {
    #[cfg(target_os = "linux")]
    return Ok(linux_prefix().join("share/relecture"));
    #[cfg(target_os = "windows")]
    {
        let executable = std::env::current_exe()?;
        let folder = executable
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Missing application directory"))?;
        Ok(folder.join("../share/relecture"))
    }
}

pub fn data_dir() -> PathBuf {
    gtk::glib::user_data_dir().join(ID)
}

fn conf_dir() -> PathBuf {
    gtk::glib::user_config_dir().join(ID)
}

pub struct Settings {
    path: PathBuf,
    config: Mutex<Config>,
}

impl Settings {
    pub fn load() -> Self {
        Self::load_from(conf_dir().join("settings.json"))
    }

    pub fn load_from(path: PathBuf) -> Self {
        let mut config: Config = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        config.threads = config.threads.clamp(1, max_threads());
        Self {
            path,
            config: Mutex::new(config),
        }
    }

    pub fn current(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    pub fn vocabulary_revision(&self) -> String {
        self.config.lock().unwrap().vocabulary.revision()
    }

    pub(crate) fn add_vocabulary_word(&self, input: &str) -> Result<bool> {
        let word = validate_word(input)?;
        let mut inserted = false;
        self.change(|config| inserted = config.vocabulary.insert(word))?;
        Ok(inserted)
    }

    pub fn remove_vocabulary_word(&self, word: &str) -> Result<()> {
        self.change(|config| config.vocabulary.remove(word))
    }

    pub fn change(&self, edit: impl FnOnce(&mut Config)) -> Result<()> {
        let mut config = self.config.lock().unwrap();
        let mut updated = config.clone();
        edit(&mut updated);
        let folder = self
            .path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(folder).with_context(|| {
            if flatpak_storage_detached() {
                STORAGE_RESTART_REQUIRED
            } else {
                "Creating the Relecture settings directory"
            }
        })?;
        let mut temporary = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer_pretty(&mut temporary, &updated)?;
        temporary.flush()?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.path)?;
        *config = updated;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_defaults_prefer_physical_cores_then_available_parallelism() {
        assert_eq!(thread_limits(Some(16), Some(32)), (16, 32));
        assert_eq!(thread_limits(Some(16), Some(6)), (6, 6));
        assert_eq!(thread_limits(Some(8), None), (8, 8));
        assert_eq!(thread_limits(None, Some(12)), (12, 12));
        assert_eq!(thread_limits(None, None), (4, 4));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn physical_cores_deduplicate_threads_and_distinguish_sockets() {
        let info = "processor: 0\nphysical id: 0\ncore id: 0\n\nprocessor: 1\nphysical id: 0\ncore id: 0\n\nprocessor: 2\nphysical id: 1\ncore id: 0";
        assert_eq!(parse_cpuinfo(info), Some(2));
        assert_eq!(parse_cpuinfo("processor: 0"), None);
    }

    #[test]
    fn existing_settings_keep_the_five_minute_default() {
        let config: Config = serde_json::from_str(r#"{"compute":"cpu","threads":2}"#).unwrap();
        assert_eq!(config.compute, Compute::Cpu);
        assert_eq!(config.threads, 2);
        assert_eq!(config.unload_model_after, ModelIdleTimeout::FiveMinutes);
    }

    #[test]
    fn successful_writes_reload_and_failed_writes_keep_the_live_settings() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("settings.json");
        let settings = Settings::load_from(path.clone());
        settings.add_vocabulary_word("Étoilune").unwrap();
        settings
            .change(|config| config.compute = Compute::Cpu)
            .unwrap();
        let stored = Settings::load_from(path.clone()).current();
        assert_eq!(stored.compute, Compute::Cpu);
        assert_eq!(
            stored.vocabulary.entries().collect::<Vec<_>>(),
            ["Étoilune"]
        );

        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(settings.remove_vocabulary_word("Étoilune").is_err());
        assert_eq!(
            settings.current().vocabulary.entries().collect::<Vec<_>>(),
            ["Étoilune"]
        );
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}
