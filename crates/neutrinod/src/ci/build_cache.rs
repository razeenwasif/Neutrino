//! Built-in host HTTP build-cache proxy (Phase 3 Item C).
//!
//! Serves content-addressed (`cas`, `ac`) and `sccache` WebDAV/HTTP cache objects
//! over HTTP/1.1 from `<state>/build-cache/<repo>/...` using per-job ephemeral
//! bearer tokens scoped to `(repo, writable)`. Pull requests receive read-only
//! tokens (`PUT` -> 403) while trusted branch pushes and local Shadow CI runs
//! receive read-write tokens.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

/// Default NAT gateway IP used by Graviton VMs to reach services on the Mac host.
pub const GRAVITON_HOST_GATEWAY: &str = "192.168.64.1";
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_OBJECT_BYTES: u64 = 256 * 1024 * 1024;
const COPY_BUF_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
struct TokenScope {
    repo: String,
    writable: bool,
}

#[derive(Default)]
struct TokenStore {
    tokens: HashMap<String, TokenScope>,
}

impl TokenStore {
    fn mint(&mut self, repo: &str, writable: bool) -> String {
        let mut raw = [0u8; 32];
        if getrandom::getrandom(&mut raw).is_err() {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            for (i, b) in raw.iter_mut().enumerate() {
                *b = ((nanos >> ((i % 16) * 8)) as u8) ^ (i as u8).wrapping_mul(31);
            }
        }
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        self.tokens.insert(token.clone(), TokenScope { repo: repo.to_string(), writable });
        token
    }

    fn revoke(&mut self, token: &str) {
        self.tokens.remove(token);
    }

    fn validate(&self, token: &str) -> Option<TokenScope> {
        self.tokens.get(token).cloned()
    }
}

/// Shared host HTTP/1.1 build-cache server (`sccache` / CAS / AC).
pub struct BuildCacheServer {
    dir: PathBuf,
    bind_ip: IpAddr,
    tokens: Arc<Mutex<TokenStore>>,
    bound: Mutex<Option<SocketAddr>>,
    start_lock: tokio::sync::Mutex<()>,
}

impl BuildCacheServer {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        Self::with_bind(dir, IpAddr::V4(Ipv4Addr::UNSPECIFIED))
    }

    pub fn with_bind(dir: PathBuf, bind_ip: IpAddr) -> Arc<Self> {
        Arc::new(Self {
            dir,
            bind_ip,
            tokens: Arc::new(Mutex::new(TokenStore::default())),
            bound: Mutex::new(None),
            start_lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Ensure the HTTP/1.1 listener is bound on the active Tokio runtime.
    pub async fn ensure_started(self: &Arc<Self>) -> Result<SocketAddr> {
        if let Some(addr) = *self.bound.lock().unwrap() {
            return Ok(addr);
        }
        let _guard = self.start_lock.lock().await;
        if let Some(addr) = *self.bound.lock().unwrap() {
            return Ok(addr);
        }
        fs::create_dir_all(&self.dir).with_context(|| format!("creating build-cache dir {}", self.dir.display()))?;
        let listener = TcpListener::bind(SocketAddr::new(self.bind_ip, 0)).await.context("binding build-cache listener")?;
        let addr = listener.local_addr()?;
        *self.bound.lock().unwrap() = Some(addr);
        let srv = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _peer)) => {
                        let s = Arc::clone(&srv);
                        tokio::spawn(async move {
                            let _ = handle_connection(s, stream).await;
                        });
                    }
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                }
            }
        });
        Ok(addr)
    }

    pub fn mint_token(&self, repo: &str, writable: bool) -> String {
        self.tokens.lock().unwrap().mint(repo, writable)
    }

    pub fn revoke_token(&self, token: &str) {
        self.tokens.lock().unwrap().revoke(token);
    }
}

/// Injects `NEUTRINO_BUILD_CACHE_*` and `SCCACHE_WEBDAV_*` into an env map unless already set.
/// Never forces `RUSTC_WRAPPER=sccache` unconditionally (caller's container may not install it).
pub fn inject_build_cache_env(
    env_cx: &mut serde_json::Map<String, serde_json::Value>,
    host_ip: &str,
    port: u16,
    repo: &str,
    token: &str,
) {
    let base_url = format!("http://{host_ip}:{port}/v1/cas/{repo}");
    let webdav_endpoint = format!("http://{host_ip}:{port}/v1/sccache/{repo}");
    for (k, v) in [
        ("NEUTRINO_BUILD_CACHE_URL", base_url.as_str()),
        ("NEUTRINO_BUILD_CACHE_TOKEN", token),
        ("SCCACHE_WEBDAV_ENDPOINT", webdav_endpoint.as_str()),
        ("SCCACHE_WEBDAV_TOKEN", token),
    ] {
        env_cx.entry(k).or_insert_with(|| serde_json::Value::String(v.to_string()));
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CacheKind {
    Sccache,
    Cas,
    Ac,
}

impl CacheKind {
    fn as_dir(&self) -> &'static str {
        match self {
            CacheKind::Sccache => "sccache",
            CacheKind::Cas => "cas",
            CacheKind::Ac => "ac",
        }
    }
}

fn is_safe_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && seg.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

fn resolve_cache_target(root: &Path, req_path: &str, token_repo: &str) -> std::result::Result<(CacheKind, PathBuf), (u16, &'static str)> {
    let path_only = req_path.split('?').next().unwrap_or(req_path);
    let trimmed = path_only.strip_prefix("/v1/").ok_or((404, "not found"))?;
    let mut parts = trimmed.splitn(3, '/');
    let kind = match parts.next() {
        Some("sccache") => CacheKind::Sccache,
        Some("cas") => CacheKind::Cas,
        Some("ac") => CacheKind::Ac,
        _ => return Err((404, "unknown cache namespace")),
    };
    let repo = parts.next().ok_or((404, "missing repo"))?;
    let key = parts.next().ok_or((400, "missing cache key"))?;
    if !is_safe_segment(repo) {
        return Err((400, "invalid repo name"));
    }
    if repo != token_repo {
        return Err((403, "token not valid for repository"));
    }
    if key.is_empty() || key.contains('\0') || key.contains('\\') {
        return Err((400, "invalid cache key"));
    }

    let mut target = root.join(repo).join(kind.as_dir());
    match kind {
        CacheKind::Cas | CacheKind::Ac => {
            if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err((400, "cas/ac key must be 64 hex chars"));
            }
            let hex = key.to_ascii_lowercase();
            target.push(&hex[..2]);
            target.push(&hex);
        }
        CacheKind::Sccache => {
            let mut seg_count = 0usize;
            for seg in key.split('/') {
                if !is_safe_segment(seg) {
                    return Err((400, "unsafe cache key path"));
                }
                target.push(seg);
                seg_count += 1;
            }
            if seg_count == 0 {
                return Err((400, "empty cache key"));
            }
        }
    }
    Ok((kind, target))
}

async fn write_response(
    stream: &mut tokio::net::tcp::OwnedWriteHalf,
    status: u16,
    reason: &str,
    content_len: Option<u64>,
    etag: Option<&str>,
    body: &[u8],
    close: bool,
) -> Result<()> {
    let conn = if close { "close" } else { "keep-alive" };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nConnection: {conn}\r\n");
    if let Some(len) = content_len {
        head.push_str(&format!("Content-Length: {len}\r\n"));
    } else {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if let Some(tag) = etag {
        head.push_str(&format!("ETag: \"{tag}\"\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await?;
    Ok(())
}

async fn handle_connection(srv: Arc<BuildCacheServer>, stream: TcpStream) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    loop {
        let mut req_line = String::new();
        let n = reader.read_line(&mut req_line).await?;
        if n == 0 {
            return Ok(());
        }
        if req_line.len() > MAX_HEADER_BYTES {
            let _ = write_half.write_all(b"HTTP/1.1 414 URI Too Long\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            return Ok(());
        }
        let trimmed_line = req_line.trim_end_matches(['\r', '\n']);
        if trimmed_line.is_empty() {
            continue;
        }
        let mut line_parts = trimmed_line.split_whitespace();
        let Some(method) = line_parts.next() else { return Ok(()) };
        let Some(raw_target) = line_parts.next() else { return Ok(()) };

        let mut header_bytes = req_line.len();
        let mut auth_token: Option<String> = None;
        let mut content_length: u64 = 0;
        let mut expect_continue = false;
        let mut close_after = false;

        loop {
            let mut hline = String::new();
            let hn = reader.read_line(&mut hline).await?;
            if hn == 0 {
                return Ok(());
            }
            header_bytes += hn;
            if header_bytes > MAX_HEADER_BYTES {
                let _ = write_half.write_all(b"HTTP/1.1 431 Headers Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                return Ok(());
            }
            let htrim = hline.trim_end_matches(['\r', '\n']);
            if htrim.is_empty() {
                break;
            }
            if let Some((name, val)) = htrim.split_once(':') {
                let val = val.trim();
                if name.eq_ignore_ascii_case("authorization") {
                    if let Some(tok) = val.strip_prefix("Bearer ").or_else(|| val.strip_prefix("bearer ")) {
                        auth_token = Some(tok.trim().to_string());
                    }
                } else if name.eq_ignore_ascii_case("content-length") {
                    content_length = val.parse::<u64>().unwrap_or(u64::MAX);
                } else if name.eq_ignore_ascii_case("expect") && val.eq_ignore_ascii_case("100-continue") {
                    expect_continue = true;
                } else if name.eq_ignore_ascii_case("connection") && val.eq_ignore_ascii_case("close") {
                    close_after = true;
                }
            }
        }

        let Some(scope) = auth_token.as_deref().and_then(|t| srv.tokens.lock().unwrap().validate(t)) else {
            if content_length > 0 {
                if method.eq_ignore_ascii_case("PUT") && content_length <= MAX_OBJECT_BYTES && !expect_continue {
                    let _ = io_drain(&mut reader, content_length).await;
                } else {
                    close_after = true;
                }
            }
            write_response(&mut write_half, 401, "Unauthorized", None, None, b"unauthorized", close_after).await?;
            if close_after {
                return Ok(());
            }
            continue;
        };

        let target = match resolve_cache_target(&srv.dir, raw_target, &scope.repo) {
            Ok(t) => t,
            Err((code, msg)) => {
                if content_length > 0 {
                    if method.eq_ignore_ascii_case("PUT") && content_length <= MAX_OBJECT_BYTES && !expect_continue {
                        let _ = io_drain(&mut reader, content_length).await;
                    } else {
                        close_after = true;
                    }
                }
                write_response(&mut write_half, code, msg, None, None, msg.as_bytes(), close_after).await?;
                if close_after {
                    return Ok(());
                }
                continue;
            }
        };

        match method {
            "GET" | "HEAD" => {
                let is_head = method == "HEAD";
                let path = target.1;
                let file_res = tokio::task::spawn_blocking(move || -> std::io::Result<Option<(u64, Vec<u8>)>> {
                    let mut f = match File::open(&path) {
                        Ok(f) => f,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                        Err(e) => return Err(e),
                    };
                    let _ = f.set_modified(SystemTime::now());
                    let len = f.metadata()?.len();
                    if is_head {
                        return Ok(Some((len, Vec::new())));
                    }
                    let mut buf = Vec::with_capacity(len as usize);
                    f.read_to_end(&mut buf)?;
                    Ok(Some((len, buf)))
                })
                .await?;

                match file_res {
                    Ok(Some((len, body))) => {
                        write_response(&mut write_half, 200, "OK", Some(len), None, &body, close_after).await?;
                    }
                    Ok(None) => {
                        write_response(&mut write_half, 404, "Not Found", None, None, b"", close_after).await?;
                    }
                    Err(_) => {
                        write_response(&mut write_half, 500, "Internal Server Error", None, None, b"", close_after).await?;
                    }
                }
                if close_after {
                    return Ok(());
                }
            }
            "PUT" => {
                if !scope.writable {
                    if content_length > 0 {
                        if content_length <= MAX_OBJECT_BYTES && !expect_continue {
                            let _ = io_drain(&mut reader, content_length).await;
                        } else {
                            close_after = true;
                        }
                    }
                    write_response(&mut write_half, 403, "Forbidden", None, None, b"read-only pull request token", close_after).await?;
                    if close_after {
                        return Ok(());
                    }
                    continue;
                }
                if content_length > MAX_OBJECT_BYTES {
                    write_response(&mut write_half, 413, "Payload Too Large", None, None, b"object exceeds 256 MiB", true).await?;
                    return Ok(());
                }
                if expect_continue {
                    write_half.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
                    write_half.flush().await?;
                }
                let path = target.1;
                let parent = path.parent().expect("target has parent").to_path_buf();
                let nonce: u64 = {
                    let mut b = [0u8; 8];
                    let _ = getrandom::getrandom(&mut b);
                    u64::from_le_bytes(b)
                };
                let tmp_path = parent.join(format!(".tmp-{}-{nonce:016x}", std::process::id()));
                let tmp_clone = tmp_path.clone();
                let f = tokio::task::spawn_blocking(move || -> std::io::Result<File> {
                    fs::create_dir_all(&parent)?;
                    File::create(&tmp_clone)
                })
                .await??;

                let mut remaining = content_length;
                let mut buf = vec![0u8; COPY_BUF_BYTES];
                let mut write_err = false;
                while remaining > 0 {
                    let to_read = remaining.min(buf.len() as u64) as usize;
                    let n = reader.read(&mut buf[..to_read]).await?;
                    if n == 0 {
                        let _ = fs::remove_file(&tmp_path);
                        return Ok(());
                    }
                    let chunk = buf[..n].to_vec();
                    let wf = f.try_clone()?;
                    let res = tokio::task::spawn_blocking(move || {
                        let mut wf = wf;
                        wf.write_all(&chunk)
                    })
                    .await?;
                    if res.is_err() {
                        write_err = true;
                        break;
                    }
                    remaining -= n as u64;
                }
                drop(f);
                let finalized = if write_err {
                    let _ = fs::remove_file(&tmp_path);
                    Err(std::io::Error::other("write failed"))
                } else {
                    let tp = tmp_path.clone();
                    let dst = path.clone();
                    tokio::task::spawn_blocking(move || fs::rename(&tp, &dst)).await?
                };
                if finalized.is_ok() {
                    write_response(&mut write_half, 201, "Created", None, None, b"", close_after).await?;
                } else {
                    write_response(&mut write_half, 500, "Internal Server Error", None, None, b"", close_after).await?;
                }
                if close_after {
                    return Ok(());
                }
            }
            _ => {
                write_response(&mut write_half, 405, "Method Not Allowed", None, None, b"", close_after).await?;
                if close_after {
                    return Ok(());
                }
            }
        }
    }
}

async fn io_drain<R: tokio::io::AsyncRead + Unpin>(r: &mut R, mut remaining: u64) -> Result<()> {
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = r.read(&mut buf[..want]).await?;
        if n == 0 {
            bail!("unexpected eof while draining request body");
        }
        remaining -= n as u64;
    }
    Ok(())
}

/// Evict least-recently-used build-cache objects when total disk size exceeds `max_bytes`.
pub(crate) fn prune_build_cache(dir: &Path, max_bytes: u64) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let mut files: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
    fn walk(p: &Path, out: &mut Vec<(PathBuf, SystemTime, u64)>) -> Result<()> {
        for entry in fs::read_dir(p)? {
            let entry = entry?;
            let path = entry.path();
            let ft = entry.file_type()?;
            if ft.is_dir() {
                walk(&path, out)?;
            } else if ft.is_file() {
                if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(".tmp-")) {
                    continue;
                }
                if let Ok(m) = entry.metadata() {
                    out.push((path, m.modified().unwrap_or(UNIX_EPOCH), m.len()));
                }
            }
        }
        Ok(())
    }
    walk(dir, &mut files)?;
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    if total <= max_bytes {
        return Ok(());
    }
    files.sort_by_key(|f| f.1);
    for (path, _, len) in files {
        if total <= max_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn put_get_head_and_pr_isolation_work() {
        let dir = tempfile::tempdir().unwrap();
        let srv = BuildCacheServer::with_bind(dir.path().to_path_buf(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        let addr = srv.ensure_started().await.unwrap();

        let rw_tok = srv.mint_token("app", true);
        let ro_tok = srv.mint_token("app", false);
        let other_tok = srv.mint_token("other", true);
        let client = reqwest::Client::new();
        let digest = "a".repeat(64);
        let cas_url = format!("http://{addr}/v1/cas/app/{digest}");
        let sccache_url = format!("http://{addr}/v1/sccache/app/01/abcdef");

        // Unauthenticated -> 401
        assert_eq!(client.get(&cas_url).send().await.unwrap().status(), 401);

        // PR token cannot PUT -> 403
        assert_eq!(client.put(&cas_url).bearer_auth(&ro_tok).body("x").send().await.unwrap().status(), 403);

        // Wrong repo token cannot GET or PUT -> 403
        assert_eq!(client.put(&cas_url).bearer_auth(&other_tok).body("x").send().await.unwrap().status(), 403);

        // Trusted token PUT + HEAD + GET
        assert_eq!(client.put(&cas_url).bearer_auth(&rw_tok).body("hello-cas").send().await.unwrap().status(), 201);
        assert_eq!(client.put(&sccache_url).bearer_auth(&rw_tok).body("hello-sccache").send().await.unwrap().status(), 201);
        let head = client.head(&cas_url).bearer_auth(&ro_tok).send().await.unwrap();
        assert_eq!(head.status(), 200);
        assert_eq!(head.headers().get("content-length").unwrap(), "9");
        let got = client.get(&cas_url).bearer_auth(&ro_tok).send().await.unwrap();
        assert_eq!(got.status(), 200);
        assert_eq!(got.text().await.unwrap(), "hello-cas");
        assert_eq!(client.get(&sccache_url).bearer_auth(&ro_tok).send().await.unwrap().text().await.unwrap(), "hello-sccache");

        // Traversal rejected -> 400
        let bad_url = format!("http://{addr}/v1/sccache/app/..%2Fescape");
        assert_eq!(client.get(&bad_url).bearer_auth(&rw_tok).send().await.unwrap().status(), 400);
        let bad_url2 = format!("http://{addr}/v1/sccache/app/../escape");
        assert_eq!(client.get(&bad_url2).bearer_auth(&rw_tok).send().await.unwrap().status(), 400);

        // Revoked token -> 401
        srv.revoke_token(&rw_tok);
        assert_eq!(client.get(&cas_url).bearer_auth(&rw_tok).send().await.unwrap().status(), 401);
    }

    #[test]
    fn prune_build_cache_evicts_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("old.bin");
        let b = dir.path().join("new.bin");
        fs::write(&a, vec![1u8; 600]).unwrap();
        fs::File::open(&a).unwrap().set_modified(SystemTime::now() - std::time::Duration::from_secs(600)).unwrap();
        fs::write(&b, vec![2u8; 600]).unwrap();

        prune_build_cache(dir.path(), 700).unwrap();
        assert!(!a.exists(), "oldest cache entry should be evicted");
        assert!(b.exists(), "newer cache entry should be retained");
    }
}
