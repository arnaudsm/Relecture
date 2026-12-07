use crate::config;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const BASE_URL: &str = "https://huggingface.co/unsloth/Qwen3.5-2B-GGUF/resolve/7938c998e44eb9f079e01a966c2d1431c6b8ef16/Qwen3.5-2B-Q5_K_M.gguf?download=true";
pub(super) const BASE_SHA256: &str =
    "1885b3a9195f8cc09da9a7a7a75afdc1e8d5cbf9fc4a499c3961dddea37098ac";
const BASE_SIZE: u64 = 1_435_238_656;
const ADAPTER_SIZE: u64 = 21_836_832;

pub(super) fn base_path() -> PathBuf {
    config::data_dir()
        .join("model-cache")
        .join(format!("qwen3.5-2b-q5_k_m-{BASE_SHA256}.gguf"))
}

pub(super) fn adapter_path() -> Result<PathBuf> {
    Ok(config::bundled_dir()?.join("models/Relecture-V1-2B-LoRA.gguf"))
}

pub fn locally_present() -> bool {
    let size_is =
        |path, size| fs::metadata(path).is_ok_and(|info| info.is_file() && info.len() == size);
    adapter_path().is_ok_and(|path| size_is(path, ADAPTER_SIZE)) && size_is(base_path(), BASE_SIZE)
}

pub fn local_model_size() -> Option<u64> {
    fs::metadata(base_path())
        .ok()
        .filter(|info| info.is_file())
        .map(|info| info.len())
}

pub fn download_on_demand() -> bool {
    on_demand_marker(&base_path()).is_file()
}

fn on_demand_marker(base: &Path) -> PathBuf {
    base.with_file_name("download-on-demand")
}

pub(super) fn delete_local_model() -> Result<()> {
    delete_base(&base_path())
}

fn delete_base(base: &Path) -> Result<()> {
    let folder = base.parent().context("Missing model cache directory")?;
    let _lock = lock_model_folder(folder)?;
    tempfile::NamedTempFile::new_in(folder)?
        .persist(on_demand_marker(base))
        .context("Saving the model download preference")?;
    match fs::remove_file(base) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result.context("Deleting the local model"),
    }
}

fn lock_model_folder(folder: &Path) -> Result<File> {
    fs::create_dir_all(folder).with_context(|| {
        if config::flatpak_storage_detached() {
            config::STORAGE_RESTART_REQUIRED
        } else {
            "Creating the local model directory"
        }
    })?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join("model.lock"))?;
    lock.lock().context("Locking the local model files")?;
    Ok(lock)
}

#[derive(Clone, Copy)]
pub enum DownloadProgress {
    Starting,
    Receiving { bytes: u64, total: u64 },
    Verifying,
}

impl DownloadProgress {
    pub fn fraction(self) -> f64 {
        match self {
            Self::Starting => 0.0,
            Self::Receiving { bytes, total } => bytes.min(total) as f64 / total.max(1) as f64,
            Self::Verifying => 1.0,
        }
    }
}

impl fmt::Display for DownloadProgress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Starting => formatter.write_str("Starting download…"),
            Self::Receiving { bytes, total } => write!(
                formatter,
                "{:.0}% · {:.2} / {:.2} GB",
                100.0 * self.fraction(),
                bytes as f64 / 1e9,
                total as f64 / 1e9,
            ),
            Self::Verifying => formatter.write_str("Verifying model files…"),
        }
    }
}

pub fn download(mut progress: impl FnMut(&str)) -> Result<()> {
    download_with_progress(|update| progress(&update.to_string()))
}

pub fn download_with_progress(progress: impl FnMut(DownloadProgress)) -> Result<()> {
    let adapter = adapter_path()?;
    ensure!(
        fs::metadata(adapter).is_ok_and(|info| info.is_file() && info.len() == ADAPTER_SIZE),
        "The bundled LoRA is missing. Reinstall Relecture."
    );
    if locally_present() {
        return Ok(());
    }

    let path = base_path();
    let folder = path.parent().context("Missing model cache directory")?;
    let _lock = lock_model_folder(folder)?;
    if locally_present() {
        return Ok(());
    }
    let agent = download_agent();
    let mut response = agent
        .get(BASE_URL)
        .call()
        .context("Downloading the base model")?;
    install_base(
        &path,
        response.body_mut().as_reader(),
        BASE_SIZE,
        BASE_SHA256,
        progress,
    )
}

fn install_base(
    path: &Path,
    input: impl Read,
    size: u64,
    sha256: &str,
    progress: impl FnMut(DownloadProgress),
) -> Result<()> {
    let folder = path.parent().context("Missing model cache directory")?;
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    verify_download(input, &mut staged, size, sha256, progress)?;
    staged.as_file().sync_all()?;
    staged
        .persist(path)
        .context("Installing the verified base model")?;
    let _ = fs::remove_file(on_demand_marker(path));
    Ok(())
}

fn download_agent() -> ureq::Agent {
    // Use the same portable provider on all three platforms. Scope it to the
    // downloader so other TLS consumers can choose their own provider.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(std::sync::Arc::new(crypto))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_recv_body(Some(Duration::from_secs(3_600)))
        .build()
        .into()
}

fn verify_download(
    mut input: impl Read,
    mut output: impl Write,
    expected_size: u64,
    expected_sha256: &str,
    mut progress: impl FnMut(DownloadProgress),
) -> Result<()> {
    let mut downloaded = 0u64;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut notified = Instant::now();
    loop {
        let count = input
            .read(&mut buffer)
            .context("Reading the model download")?;
        if count == 0 {
            break;
        }
        let bytes = &buffer[..count];
        downloaded += count as u64;
        ensure!(
            downloaded <= expected_size,
            "The model download exceeds the expected size."
        );
        digest.update(bytes);
        output.write_all(bytes)?;
        if notified.elapsed() >= Duration::from_millis(250) {
            progress(DownloadProgress::Receiving {
                bytes: downloaded,
                total: expected_size,
            });
            notified = Instant::now();
        }
    }

    ensure!(
        downloaded == expected_size,
        "The model download is incomplete."
    );
    progress(DownloadProgress::Verifying);
    ensure!(
        format!("{:x}", digest.finalize()) == expected_sha256,
        "The model checksum does not match."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_checks_length_and_content_before_publication() {
        let payload = b"GGUF model";
        let hash = format!("{:x}", Sha256::digest(payload));
        let size = payload.len() as u64;
        let cases = [
            (payload.as_slice(), size, hash.as_str(), None),
            (
                payload.as_slice(),
                size + 1,
                hash.as_str(),
                Some("incomplete"),
            ),
            (
                payload.as_slice(),
                size - 1,
                hash.as_str(),
                Some("expected size"),
            ),
            (payload.as_slice(), size, "bad checksum", Some("checksum")),
        ];
        for (input, size, hash, error) in cases {
            let mut staged = Vec::new();
            let result = verify_download(input, &mut staged, size, hash, |_| {});
            match error {
                Some(fragment) => assert!(result.unwrap_err().to_string().contains(fragment)),
                None => {
                    result.unwrap();
                    assert_eq!(staged, payload);
                }
            }
        }
    }

    #[test]
    fn deletion_only_removes_the_downloaded_model_and_remembers_the_choice() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path().join("base.gguf");
        let other = directory.path().join("other.gguf");
        fs::write(&base, b"downloaded model").unwrap();
        fs::write(&other, b"other file").unwrap();

        delete_base(&base).unwrap();
        assert!(!base.exists());
        assert!(on_demand_marker(&base).is_file());
        assert_eq!(fs::read(other).unwrap(), b"other file");
        delete_base(&base).unwrap();
    }

    #[test]
    fn deleted_model_can_be_downloaded_again_after_an_interrupted_retry() {
        let directory = tempfile::tempdir().unwrap();
        let base = directory.path().join("base.gguf");
        let payload = b"verified replacement model";
        let size = payload.len() as u64;
        let hash = format!("{:x}", Sha256::digest(payload));
        fs::write(&base, b"model to remove").unwrap();
        delete_base(&base).unwrap();

        let _lock = lock_model_folder(directory.path()).unwrap();
        let error = install_base(&base, &payload[..4], size, &hash, |_| {}).unwrap_err();
        assert!(error.to_string().contains("incomplete"));
        assert!(!base.exists());
        assert!(on_demand_marker(&base).is_file());

        install_base(&base, payload.as_slice(), size, &hash, |_| {}).unwrap();
        assert_eq!(fs::read(&base).unwrap(), payload);
        assert!(!on_demand_marker(&base).exists());
    }
}
