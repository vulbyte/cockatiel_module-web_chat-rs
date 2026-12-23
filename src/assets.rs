//! Avatar asset pipeline.
//!
//! Platform avatar URLs are hotlinked today (expiry, hotlink-blocking and CORS
//! risks). This module downloads avatars once, caches them on disk, and serves
//! them from a tiny local HTTP server so the OBS overlay loads a stable local
//! URL instead of the third-party CDN.
//!
//! - `localize` rewrites a frame's `avatar_url` to `http://127.0.0.1:<port>/asset/<key>`
//!   and remembers the source URL for that key.
//! - On request the server serves the cached file, or (lazily) downloads it
//!   from the remembered source, stores it, and serves it.
//! - A TTL eviction task deletes files not touched for `avatar_ttl_hours`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::config::WebChatConfig;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36";

pub struct AssetCache {
    dir: PathBuf,
    port: u16,
    max_bytes: u64,
    ttl_hours: u32,
    /// key -> source URL, for lazy fetch on a miss.
    sources: Mutex<HashMap<String, String>>,
    client: reqwest::Client,
    /// True once the asset server has bound its port. Until then (or if binding
    /// fails due to a port conflict) `localize` leaves the external URL intact so
    /// the overlay still loads the avatar from the CDN.
    enabled: AtomicBool,
}

/// A stable, filesystem-safe key for a source URL (SHA-256, first 32 hex chars).
fn key_for(url: &str) -> String {
    let mut h = Sha256::new();
    h.update(url.as_bytes());
    let digest = h.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..32].to_string()
}

fn content_type_from_ext(url: &str) -> Option<&'static str> {
    let lower = url.to_ascii_lowercase();
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    if path.ends_with(".gif") {
        Some("image/gif")
    } else if path.ends_with(".webp") {
        Some("image/webp")
    } else if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        Some("image/jpeg")
    } else if path.ends_with(".png") {
        Some("image/png")
    } else {
        None
    }
}

impl AssetCache {
    pub fn new(config: &WebChatConfig) -> Arc<Self> {
        let dir = PathBuf::from(&config.avatar_cache_dir);
        let _ = std::fs::create_dir_all(&dir);
        Arc::new(Self {
            dir,
            port: config.avatar_server_port,
            max_bytes: config.avatar_max_bytes.max(1024),
            ttl_hours: config.avatar_ttl_hours.max(1),
            sources: Mutex::new(HashMap::new()),
            client: reqwest::Client::new(),
            enabled: AtomicBool::new(false),
        })
    }

    fn asset_path(&self, key: &str) -> PathBuf {
        self.dir.join(key)
    }

    fn ct_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.ct"))
    }

    /// Rewrite `value["avatar_url"]` (a source URL) to the local asset URL and
    /// remember the source for lazy fetch. Non-empty, non-local URLs only.
    pub fn localize(&self, value: &mut serde_json::Value) {
        let Some(url) = value.get("avatar_url").and_then(|v| v.as_str()) else {
            return;
        };
        if url.is_empty() || url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:") {
            return;
        }
        // Only rewrite to the local asset URL when the asset server is actually
        // serving; otherwise keep the external URL so the icon still loads.
        if !self.enabled.load(Ordering::SeqCst) {
            return;
        }
        let key = key_for(url);
        if let Ok(mut map) = self.sources.lock() {
            map.insert(key.clone(), url.to_string());
        }
        let local = format!("http://127.0.0.1:{}/asset/{}", self.port, key);
        value["avatar_url_fallback"] = serde_json::Value::String(url.to_string());
        value["avatar_url"] = serde_json::Value::String(local);
    }

    /// Localize every `avatar_url` in a `user_meta` users array.
    pub fn localize_users(&self, value: &mut serde_json::Value) {
        if let Some(users) = value.get_mut("users").and_then(|u| u.as_array_mut()) {
            for user in users {
                self.localize(user);
            }
        }
    }

    async fn fetch_and_store(&self, key: &str) -> Option<Vec<u8>> {
        let source = self.sources.lock().ok()?.get(key).cloned()?;
        let res = self
            .client
            .get(&source)
            .header("User-Agent", USER_AGENT)
            .send()
            .await
            .ok()?;
        if !res.status().is_success() {
            return None;
        }
        if let Some(len) = res.content_length() {
            if len > self.max_bytes {
                return None;
            }
        }
        let ct = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .or_else(|| content_type_from_ext(&source).map(str::to_string))
            .unwrap_or_else(|| "image/png".to_string());
        let bytes = res.bytes().await.ok()?;
        if bytes.len() as u64 > self.max_bytes {
            return None;
        }
        let _ = tokio::fs::write(self.asset_path(key), &bytes).await;
        let _ = tokio::fs::write(self.ct_path(key), ct.as_bytes()).await;
        Some(bytes.to_vec())
    }

    /// Serve the cache on the configured port (loopback only). Never returns
    /// except on a bind error.
    pub async fn run_server(self: Arc<Self>) -> std::io::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", self.port)).await?;
        self.enabled.store(true, Ordering::SeqCst);
        tracing::info!("avatar asset server listening on 127.0.0.1:{}", self.port);
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                continue;
            };
            let cache = Arc::clone(&self);
            tokio::spawn(async move {
                let _ = serve_one(&mut sock, &cache).await;
            });
        }
    }

    /// Delete cached files not touched within the TTL. Call periodically.
    pub async fn evict(&self) {
        let ttl = Duration::from_secs(self.ttl_hours as u64 * 3600);
        let now = SystemTime::now();
        let Ok(mut entries) = tokio::fs::read_dir(&self.dir).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            let age = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .unwrap_or_default();
            if age > ttl {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }
}

async fn serve_one(sock: &mut tokio::net::TcpStream, cache: &AssetCache) -> std::io::Result<()> {
    let mut buf = vec![0u8; 2048];
    let n = sock.read(&mut buf).await?;
    let req = String::from_utf8_lossy(&buf[..n]);
    let path = req
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("");

    let key = path.strip_prefix("/asset/").unwrap_or("");
    let valid = !key.is_empty()
        && key.len() <= 64
        && key.chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return write_404(sock).await;
    }

    let file = cache.asset_path(key);
    let mut body = match tokio::fs::read(&file).await {
        Ok(b) => Some(b),
        Err(_) => cache.fetch_and_store(key).await,
    };
    if body.is_none() {
        return write_404(sock).await;
    }
    let ct = tokio::fs::read_to_string(cache.ct_path(key))
        .await
        .unwrap_or_else(|_| "image/png".to_string());
    let body = body.take().unwrap();
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: max-age=86400\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(header.as_bytes()).await?;
    sock.write_all(&body).await?;
    sock.flush().await?;
    Ok(())
}

async fn write_404(sock: &mut tokio::net::TcpStream) -> std::io::Result<()> {
    let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n";
    sock.write_all(resp.as_bytes()).await?;
    sock.flush().await
}
