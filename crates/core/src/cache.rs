use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use reqwest::header::{ACCEPT_LANGUAGE, HeaderMap, HeaderValue, REFERER, USER_AGENT as HDR_USER_AGENT};
use sha2::{Digest, Sha256};

use crate::bili::api::normalize_cover_url;
use crate::bili::client::{USER_AGENT, WEB_BASE};
use crate::bili::wbi::to_lower_hex;
use crate::config::XdgPaths;
use crate::error::{BiliError, Result};

pub const DEFAULT_COVER_CACHE_MAX_BYTES: u64 = 100 * 1024 * 1024;
const COVER_TIMEOUT: Duration = Duration::from_secs(15);
const ACCEPT_LANG: &str = "zh-CN,zh;q=0.9,en;q=0.8";

static NEXT_TMP_ID: AtomicU64 = AtomicU64::new(0);

/// Compute the local cache path (`<dir>/<sha256>.jpg`) for a cover URL.
pub fn cover_cache_path(dir: &Path, url: &str) -> PathBuf {
    let normalized = normalize_cover_url(url);
    let digest = Sha256::digest(normalized.as_bytes());
    let hash = to_lower_hex(&digest);
    dir.join(format!("{hash}.jpg"))
}

/// Disk-backed cover image cache with SHA-256 filenames, atomic writes, and LRU eviction.
#[derive(Clone, Debug)]
pub struct CoverCache {
    dir: PathBuf,
    max_bytes: u64,
    http: reqwest::Client,
}

impl CoverCache {
    pub fn new(paths: &XdgPaths) -> Result<Self> {
        Self::with_max_bytes(paths.covers_dir(), DEFAULT_COVER_CACHE_MAX_BYTES)
    }

    pub fn with_max_bytes(dir: PathBuf, max_bytes: u64) -> Result<Self> {
        Self::build(dir, max_bytes, false)
    }

    #[cfg(test)]
    fn with_no_proxy(dir: PathBuf, max_bytes: u64) -> Result<Self> {
        Self::build(dir, max_bytes, true)
    }

    fn build(dir: PathBuf, max_bytes: u64, no_proxy: bool) -> Result<Self> {
        let mut builder = reqwest::Client::builder().timeout(COVER_TIMEOUT);
        if no_proxy {
            builder = builder.no_proxy();
        }
        let http = builder.build().map_err(|err| {
            BiliError::Network(format!(
                "failed to build cover HTTP client: {}",
                err.without_url()
            ))
        })?;
        Ok(Self {
            dir,
            max_bytes,
            http,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Compute the local cache path (`<dir>/<sha256>.jpg`) for a cover URL.
    pub fn cache_path_for(&self, url: &str) -> PathBuf {
        cover_cache_path(&self.dir, url)
    }

    /// Ensure the cover image at `url` is cached on disk and return its local path.
    pub async fn ensure_cached(&self, url: &str) -> Result<PathBuf> {
        let normalized = normalize_cover_url(url);
        if normalized.is_empty() {
            return Err(BiliError::InvalidArgument(
                "cover url must not be empty".into(),
            ));
        }

        let target = self.cache_path_for(&normalized);
        if target.is_file() {
            touch_mtime(&target);
            return Ok(target);
        }

        fs::create_dir_all(&self.dir)?;

        let response = self
            .http
            .get(&normalized)
            .headers(cover_request_headers())
            .send()
            .await
            .map_err(|err| {
                BiliError::Network(format!("cover download failed: {}", err.without_url()))
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(BiliError::Network(format!(
                "cover download HTTP {}",
                status.as_u16()
            )));
        }
        let bytes = response.bytes().await.map_err(|err| {
            BiliError::Network(format!("cover read failed: {}", err.without_url()))
        })?;
        if bytes.is_empty() {
            return Err(BiliError::Upstream("cover response body is empty".into()));
        }

        write_atomic(&self.dir, &target, &bytes)?;
        self.evict_if_needed(&target)?;
        Ok(target)
    }

    fn evict_if_needed(&self, keep_path: &Path) -> Result<()> {
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;

        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jpg") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let len = meta.len();
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total_bytes = total_bytes.saturating_add(len);
            entries.push((path, len, modified));
        }

        if total_bytes <= self.max_bytes {
            return Ok(());
        }

        entries.sort_by_key(|a| a.2);

        for (path, len, _) in entries {
            if total_bytes <= self.max_bytes {
                break;
            }
            if path == keep_path {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => total_bytes = total_bytes.saturating_sub(len),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    total_bytes = total_bytes.saturating_sub(len);
                }
                Err(err) => return Err(BiliError::Io(err)),
            }
        }
        Ok(())
    }
}

fn cover_request_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(HDR_USER_AGENT, HeaderValue::from_static(USER_AGENT));
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static(ACCEPT_LANG));
    let referer = format!("{WEB_BASE}/");
    if let Ok(value) = HeaderValue::from_str(&referer) {
        headers.insert(REFERER, value);
    }
    headers
}

fn touch_mtime(path: &Path) {
    if let Ok(file) = OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

fn write_atomic(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("cover");
    let seq = NEXT_TMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".{stem}.{}.{seq}.tmp", std::process::id()));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;

    let write_res = file.write_all(bytes).and_then(|()| file.flush());
    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(BiliError::Io(err));
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(BiliError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "bilimusic-cache-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    async fn spawn_image_server(payload: Vec<u8>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);

        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let payload = payload.clone();
                let hits = Arc::clone(&hits_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = socket.read(&mut buf).await;
                    hits.fetch_add(1, Ordering::SeqCst);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(&payload).await;
                });
            }
        });

        (format!("http://{addr}"), hits)
    }

    #[test]
    fn cover_cache_path_uses_sha256_jpg_and_normalizes_protocol_relative_urls() {
        let root = unique_temp_dir("path");
        let cache = CoverCache::with_max_bytes(root.clone(), DEFAULT_COVER_CACHE_MAX_BYTES).unwrap();
        let p1 = cache.cache_path_for("//i0.hdslb.com/bfs/archive/abc.jpg");
        let p2 = cache.cache_path_for("https://i0.hdslb.com/bfs/archive/abc.jpg");
        assert_eq!(p1, p2);
        assert_eq!(p1.parent(), Some(root.as_path()));
        assert_eq!(p1.extension().and_then(|e| e.to_str()), Some("jpg"));
        let stem = p1.file_stem().and_then(|s| s.to_str()).unwrap();
        assert_eq!(stem.len(), 64);
        assert!(stem.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }

    #[tokio::test]
    async fn cover_cache_downloads_atomically_and_reuses_existing_file() {
        let root = unique_temp_dir("atomic");
        let bytes = vec![0xFFu8, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4];
        let (base, hits) = spawn_image_server(bytes.clone()).await;
        let cache = CoverCache::with_no_proxy(root.clone(), DEFAULT_COVER_CACHE_MAX_BYTES).unwrap();

        let url = format!("{base}/cover1.jpg");
        let path1 = cache.ensure_cached(&url).await.unwrap();
        assert_eq!(fs::read(&path1).unwrap(), bytes);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let path2 = cache.ensure_cached(&url).await.unwrap();
        assert_eq!(path1, path2);
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("tmp"))
            .collect();
        assert!(leftovers.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn cover_cache_evicts_least_recently_used_entries_over_max_bytes() {
        let root = unique_temp_dir("lru");
        let (base, _) = spawn_image_server(vec![42u8; 40]).await;
        let cache = CoverCache::with_no_proxy(root.clone(), 80).unwrap();

        let url1 = format!("{base}/1.jpg");
        let url2 = format!("{base}/2.jpg");
        let url3 = format!("{base}/3.jpg");

        let p1 = cache.ensure_cached(&url1).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        let p2 = cache.ensure_cached(&url2).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Touch p1 so p2 becomes least recently used.
        let _ = cache.ensure_cached(&url1).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        let p3 = cache.ensure_cached(&url3).await.unwrap();

        assert!(p1.exists(), "recently accessed p1 should stay");
        assert!(!p2.exists(), "least recently used p2 should be evicted");
        assert!(p3.exists(), "newly added p3 should stay");

        let _ = fs::remove_dir_all(&root);
    }
}
