//! Downloads model files at a pinned revision, checking size and SHA-256.

use crate::cloud::APP_TITLE;
use futures_util::{StreamExt, TryStreamExt};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Write;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Parallel file downloads.
const PARALLEL_DOWNLOADS: usize = 4;

/// Attempts per file before the download fails.
const ATTEMPTS: usize = 3;

/// One file of a pinned model, relative to its folder.
#[derive(Clone)]
pub(crate) struct WeightFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DownloadError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadError::Cancelled => write!(f, "download cancelled"),
            DownloadError::Failed(reason) => write!(f, "{reason}"),
        }
    }
}

fn failed(e: impl std::fmt::Display) -> DownloadError {
    DownloadError::Failed(e.to_string())
}

pub(crate) fn is_complete(dir: &Path, file: &WeightFile) -> bool {
    // Contents were verified when the file was downloaded; the size catches
    // truncation and replacement by another version.
    dir.join(&file.path)
        .metadata()
        .is_ok_and(|m| m.len() == file.size)
}

/// Downloads `files` from `base_url` into `dir`, checking size and SHA-256 of
/// each. Blocks; `progress` gets the value of `downloaded` every 200 ms (and
/// once at the end) and may cancel.
pub(crate) fn download_files(
    base_url: String,
    dir: &Path,
    files: Vec<WeightFile>,
    downloaded: &Arc<AtomicU64>,
    progress: &mut dyn FnMut(u64) -> ControlFlow<()>,
) -> Result<(), DownloadError> {
    let cancel = Arc::new(AtomicBool::new(false));
    let worker = {
        let dir = dir.to_path_buf();
        let downloaded = Arc::clone(downloaded);
        let cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(failed)?
                .block_on(fetch_all(base_url, dir, files, downloaded, cancel))
        })
    };
    while !worker.is_finished() {
        if progress(downloaded.load(Ordering::SeqCst)).is_break() {
            cancel.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let outcome = worker
        .join()
        .unwrap_or_else(|_| Err(failed("the download thread panicked")));
    let _ = progress(downloaded.load(Ordering::SeqCst));
    outcome
}

async fn fetch_all(
    base_url: String,
    dir: PathBuf,
    files: Vec<WeightFile>,
    downloaded: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> Result<(), DownloadError> {
    let client = reqwest::Client::builder()
        .user_agent(APP_TITLE)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(failed)?;
    futures_util::stream::iter(files.iter().map(Ok))
        .try_for_each_concurrent(PARALLEL_DOWNLOADS, |file| {
            fetch_with_retries(&client, &base_url, &dir, file, &downloaded, &cancel)
        })
        .await
}

async fn fetch_with_retries(
    client: &reqwest::Client,
    base_url: &str,
    dir: &Path,
    file: &WeightFile,
    downloaded: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<(), DownloadError> {
    let dest = dir.join(&file.path);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut partial = OsString::from(dest.as_os_str());
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let url = format!("{base_url}/{}", file.path);

    let mut last_error = String::new();
    for _ in 0..ATTEMPTS {
        let mut written = 0;
        let outcome = fetch_once(
            client,
            &url,
            &partial,
            file,
            downloaded,
            cancel,
            &mut written,
        )
        .await;
        if outcome.is_ok() {
            return std::fs::rename(&partial, &dest).map_err(failed);
        }
        downloaded.fetch_sub(written, Ordering::SeqCst);
        let _ = std::fs::remove_file(&partial);
        match outcome {
            Err(DownloadError::Failed(reason)) => last_error = reason,
            other => return other,
        }
    }
    Err(DownloadError::Failed(format!(
        "{}: {last_error}",
        file.path
    )))
}

async fn fetch_once(
    client: &reqwest::Client,
    url: &str,
    partial: &Path,
    file: &WeightFile,
    downloaded: &AtomicU64,
    cancel: &AtomicBool,
    written: &mut u64,
) -> Result<(), DownloadError> {
    let response = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?;
    let mut out = std::fs::File::create(partial).map_err(failed)?;
    let mut hasher = Sha256::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        if cancel.load(Ordering::SeqCst) {
            return Err(DownloadError::Cancelled);
        }
        let chunk = chunk.map_err(failed)?;
        out.write_all(&chunk).map_err(failed)?;
        hasher.update(&chunk);
        *written += chunk.len() as u64;
        downloaded.fetch_add(chunk.len() as u64, Ordering::SeqCst);
        if *written > file.size {
            return Err(failed("larger than expected"));
        }
    }
    out.flush().map_err(failed)?;
    if *written != file.size {
        return Err(failed(format!("got {} of {} bytes", written, file.size)));
    }
    if format!("{:x}", hasher.finalize()) != file.sha256 {
        return Err(failed("checksum mismatch"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_of_another_size_is_not_complete() {
        let dir = tempfile::tempdir().unwrap();
        let file = WeightFile {
            path: "model.gguf".to_string(),
            size: 5,
            sha256: String::new(),
        };
        assert!(!is_complete(dir.path(), &file));
        std::fs::write(dir.path().join(&file.path), b"1234").unwrap();
        assert!(!is_complete(dir.path(), &file));
        std::fs::write(dir.path().join(&file.path), b"12345").unwrap();
        assert!(is_complete(dir.path(), &file));
    }
}
