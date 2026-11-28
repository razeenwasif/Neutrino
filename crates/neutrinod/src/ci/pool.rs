//! Multi-Mac Graviton worker pool for horizontal CI bursting (Phase 4 Item K).
//!
//! Reads paired Graviton hosts from `~/Library/Application Support/Graviton/hosts.json`,
//! opens TLS connections pinned to each host's exact SHA-256 certificate fingerprint,
//! authenticates with its paired device token, and overflows CI jobs when this Mac's
//! local Graviton capacity is saturated.

use std::collections::HashSet;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::runner::{CONTAINER_PREFIX, JobBox, Owned, WORKSPACE, shell_script};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WorkerMode {
    #[default]
    None,
    Auto,
    Hosts(Vec<String>),
}

impl FromStr for WorkerMode {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return Ok(WorkerMode::None);
        }
        if trimmed.eq_ignore_ascii_case("auto") {
            return Ok(WorkerMode::Auto);
        }
        let hosts: Vec<String> = trimmed
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(String::from)
            .collect();
        if hosts.is_empty() {
            Ok(WorkerMode::None)
        } else {
            Ok(WorkerMode::Hosts(hosts))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GravitonHost {
    pub name: String,
    pub address: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    pub port: u16,
    #[serde(default)]
    pub service_name: Option<String>,
    pub fingerprint: String,
    pub token: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub host_name: String,
}

impl GravitonHost {
    pub fn candidate_addresses(&self) -> Vec<String> {
        let mut out = Vec::new();
        for a in std::iter::once(&self.address).chain(self.addresses.iter()) {
            let t = a.trim();
            if !t.is_empty() && !out.iter().any(|x: &String| x == t) {
                out.push(t.to_string());
            }
        }
        out
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct GravitonHosts {
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub hosts: Vec<GravitonHost>,
}

pub fn hosts_json_path() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Application Support/Graviton/hosts.json")
}

#[derive(Debug)]
struct PinnedFingerprintVerifier {
    expected_sha256: String,
    algs: WebPkiSupportedAlgorithms,
}

impl PinnedFingerprintVerifier {
    fn new(expected_sha256: &str) -> Self {
        Self {
            expected_sha256: expected_sha256.trim().to_ascii_lowercase(),
            algs: rustls::crypto::ring::default_provider().signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for PinnedFingerprintVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let digest = ring::digest::digest(&ring::digest::SHA256, end_entity.as_ref());
        let actual: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if actual.len() == self.expected_sha256.len()
            && actual.as_bytes().iter().zip(self.expected_sha256.as_bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
        {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(format!(
                "graviton TLS certificate fingerprint mismatch: expected {}, got {actual}",
                self.expected_sha256
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

pub struct RemoteWorker {
    pub host: GravitonHost,
    connector: TlsConnector,
    healthy: AtomicBool,
    active_jobs: AtomicUsize,
}

impl RemoteWorker {
    pub fn new(host: GravitonHost) -> Result<Arc<Self>> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = Arc::new(PinnedFingerprintVerifier::new(&host.fingerprint));
        let cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        Ok(Arc::new(Self {
            host,
            connector: TlsConnector::from(Arc::new(cfg)),
            healthy: AtomicBool::new(true),
            active_jobs: AtomicUsize::new(0),
        }))
    }

    pub fn name(&self) -> &str {
        &self.host.name
    }

    pub fn is_healthy(&self) -> bool {
        self.healthy.load(Ordering::Relaxed)
    }

    pub fn active_jobs(&self) -> usize {
        self.active_jobs.load(Ordering::Relaxed)
    }

    /// Determine this coordinator's local IP address reachable from this remote worker.
    pub fn coordinator_ip_for(&self) -> Option<String> {
        for addr in self.host.candidate_addresses() {
            let target = format!("{addr}:{}", self.host.port);
            if let Ok(mut resolved) = target.to_socket_addrs()
                && let Some(sa) = resolved.next()
            {
                let bind = if sa.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                if let Ok(sock) = UdpSocket::bind(bind)
                    && sock.connect(sa).is_ok()
                    && let Ok(local) = sock.local_addr()
                {
                    let ip = local.ip();
                    if !ip.is_loopback() {
                        return Some(ip.to_string());
                    }
                    return Some("127.0.0.1".into());
                }
            }
        }
        None
    }

    async fn connect_authed(&self) -> Result<TlsStream<TcpStream>> {
        let mut last_err = anyhow!("no candidate address for host {}", self.host.name);
        for addr_str in self.host.candidate_addresses() {
            let target = format!("{addr_str}:{}", self.host.port);
            let addrs: Vec<SocketAddr> = match target.to_socket_addrs() {
                Ok(it) => it.collect(),
                Err(e) => {
                    last_err = e.into();
                    continue;
                }
            };
            for sa in addrs {
                let tcp = match tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(sa)).await {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        last_err = e.into();
                        continue;
                    }
                    Err(_) => {
                        last_err = anyhow!("TCP connect to {sa} timed out");
                        continue;
                    }
                };
                let server_name = ServerName::try_from("graviton.local").expect("static server name");
                let mut tls = match tokio::time::timeout(Duration::from_secs(5), self.connector.connect(server_name, tcp)).await {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        last_err = anyhow!("TLS handshake with {} ({sa}): {e}", self.host.name);
                        continue;
                    }
                    Err(_) => {
                        last_err = anyhow!("TLS handshake with {} timed out", self.host.name);
                        continue;
                    }
                };
                let auth_req = json!({ "method": "auth", "params": { "token": self.host.token } });
                tls.write_all(format!("{auth_req}\n").as_bytes()).await?;
                tls.flush().await?;
                let mut reader = BufReader::new(tls);
                let mut line = String::new();
                let n = tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
                    .await
                    .context("auth response timed out")??;
                if n == 0 {
                    last_err = anyhow!("{} closed connection before auth response", self.host.name);
                    continue;
                }
                let resp: Value = serde_json::from_str(&line).context("parsing auth response")?;
                if resp["type"] != "authenticated" {
                    let msg = resp["data"]["message"].as_str().unwrap_or("auth failed");
                    bail!("auth to {} failed: {msg}", self.host.name);
                }
                return Ok(reader.into_inner());
            }
        }
        Err(last_err)
    }

    pub async fn call(&self, request: Value) -> Result<Value> {
        let tls = self.connect_authed().await?;
        let (read, mut write) = tokio::io::split(tls);
        write.write_all(format!("{request}\n").as_bytes()).await?;
        write.flush().await?;
        let mut lines = BufReader::new(read).lines();
        let line = tokio::time::timeout(Duration::from_secs(30 * 60), lines.next_line())
            .await
            .map_err(|_| anyhow!("remote gravitond {} timed out", self.host.name))??
            .ok_or_else(|| anyhow!("remote gravitond {} closed connection", self.host.name))?;
        let v: Value = serde_json::from_str(&line).context("parsing remote gravitond response")?;
        if v["type"] == "error" {
            bail!("{}", v["data"]["message"].as_str().unwrap_or("remote gravitond error"));
        }
        Ok(v)
    }

    pub async fn ping(&self) -> Result<()> {
        let v = self.call(json!({ "method": "ping" })).await?;
        if v["type"] != "pong" {
            bail!("unexpected ping response from {}: {}", self.host.name, v["type"]);
        }
        Ok(())
    }

    pub async fn upload_workspace(&self, ws_name: &str, local_dir: &Path) -> Result<String> {
        let dir = local_dir.to_path_buf();
        let b64 = tokio::task::spawn_blocking(move || pack_workspace_base64(&dir)).await??;
        let v = self
            .call(json!({
                "method": "upload_workspace",
                "params": { "name": ws_name, "tar_gz_base64": b64 }
            }))
            .await?;
        v["data"]["path"].as_str().map(String::from).context("missing uploaded workspace path")
    }

    pub async fn remove_workspace(&self, ws_name: &str) -> Result<()> {
        let _ = self
            .call(json!({
                "method": "remove_workspace",
                "params": { "name": ws_name }
            }))
            .await?;
        Ok(())
    }

    pub async fn download_artifact(&self, ws_name: &str, rel_path: &str) -> Result<Vec<u8>> {
        let v = self
            .call(json!({
                "method": "download_artifact",
                "params": { "workspace": ws_name, "path": rel_path }
            }))
            .await?;
        let b64 = v["data"]["bytes_base64"].as_str().context("missing artifact bytes_base64")?;
        Ok(base64::engine::general_purpose::STANDARD.decode(b64)?)
    }

    pub async fn start_container(&self, b: &JobBox, remote_workspace_path: &str) -> Result<String> {
        let v = self
            .call(json!({
                "method": "run",
                "params": {
                    "image": b.image,
                    "name": b.name,
                    "command": ["sh", "-c", "while :; do sleep 3600; done"],
                    "env": ["CI=true"],
                    "cpus": b.cpus,
                    "memory_mib": b.memory_mib,
                    "ports": [],
                    "volumes": [format!("{remote_workspace_path}:{WORKSPACE}")],
                }
            }))
            .await?;
        v["data"]["id"].as_str().map(String::from).context("missing container id")
    }

    pub async fn exec(
        &self,
        container: &str,
        dir: &str,
        script: &str,
        env: &[(String, String)],
        out: mpsc::Sender<Vec<u8>>,
    ) -> Result<i32> {
        let cmd_script = shell_script(WORKSPACE, dir, script)?;
        let tls = self.connect_authed().await?;
        let (read, mut write) = tokio::io::split(tls);
        let request = json!({
            "method": "exec",
            "params": {
                "id": container,
                "command": ["sh", "-c", cmd_script],
                "tty": false,
                "env": env.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>(),
            }
        });
        write.write_all(format!("{request}\n").as_bytes()).await?;
        write.flush().await?;
        let mut lines = BufReader::new(read).lines();
        while let Some(line) = lines.next_line().await? {
            let v: Value = serde_json::from_str(&line).context("reading remote exec output")?;
            match v["type"].as_str() {
                Some("exec_output") => {
                    let bytes: Vec<u8> = serde_json::from_value(v["data"]["data"].clone()).unwrap_or_default();
                    if out.send(bytes).await.is_err() {
                        break;
                    }
                }
                Some("exec_exited") => return Ok(v["data"]["code"].as_i64().unwrap_or(-1) as i32),
                Some("error") => bail!("{}", v["data"]["message"].as_str().unwrap_or("remote exec failed")),
                _ => {}
            }
        }
        bail!("remote container stopped before step finished")
    }

    pub async fn stop(&self, container: &str) {
        let _ = self.call(json!({ "method": "stop", "params": { "id": container } })).await;
    }

    pub async fn remove(&self, container: &str) {
        let _ = self.call(json!({ "method": "remove", "params": { "id": container } })).await;
    }

    pub async fn owned(&self) -> Result<Vec<Owned>> {
        let v = self.call(json!({ "method": "list_containers" })).await?;
        let arr = v["data"].as_array().cloned().unwrap_or_default();
        Ok(arr
            .into_iter()
            .filter_map(|c| {
                let id = c["id"].as_str()?.to_string();
                let name = c["name"].as_str()?.to_string();
                let status = c["status"].as_str().unwrap_or("");
                if !name.starts_with(CONTAINER_PREFIX) {
                    return None;
                }
                Some(Owned { id, name, running: status == "running" })
            })
            .collect())
    }
}

pub struct RemoteLease {
    pub worker: Arc<RemoteWorker>,
}

impl Drop for RemoteLease {
    fn drop(&mut self) {
        self.worker.active_jobs.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct GravitonPool {
    workers: Vec<Arc<RemoteWorker>>,
}

impl GravitonPool {
    pub fn load_default(mode: &WorkerMode) -> Result<Option<Arc<Self>>> {
        Self::load_from(&hosts_json_path(), mode)
    }

    pub fn load_from(path: &Path, mode: &WorkerMode) -> Result<Option<Arc<Self>>> {
        if *mode == WorkerMode::None {
            return Ok(None);
        }
        let hosts: GravitonHosts = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => GravitonHosts::default(),
            Err(e) => return Err(e.into()),
        };
        let selected: Vec<GravitonHost> = match mode {
            WorkerMode::None => Vec::new(),
            WorkerMode::Auto => hosts.hosts,
            WorkerMode::Hosts(names) => hosts
                .hosts
                .into_iter()
                .filter(|h| names.iter().any(|n| n.eq_ignore_ascii_case(&h.name)))
                .collect(),
        };
        let mut workers = Vec::with_capacity(selected.len());
        for h in selected {
            workers.push(RemoteWorker::new(h)?);
        }
        if workers.is_empty() {
            return Ok(None);
        }
        Ok(Some(Arc::new(Self { workers })))
    }

    pub fn workers(&self) -> &[Arc<RemoteWorker>] {
        &self.workers
    }

    pub fn worker(&self, host_name: &str) -> Option<Arc<RemoteWorker>> {
        self.workers.iter().find(|w| w.name().eq_ignore_ascii_case(host_name)).cloned()
    }

    pub async fn refresh_health(&self) {
        for w in &self.workers {
            let ok = w.ping().await.is_ok();
            w.healthy.store(ok, Ordering::Relaxed);
        }
    }

    /// Acquire the least-loaded healthy worker for overflow bursting.
    pub fn try_acquire_overflow(&self) -> Option<RemoteLease> {
        let chosen = self
            .workers
            .iter()
            .filter(|w| w.is_healthy())
            .min_by_key(|w| w.active_jobs())
            .cloned()?;
        chosen.active_jobs.fetch_add(1, Ordering::Relaxed);
        Some(RemoteLease { worker: chosen })
    }

    /// Reap orphaned `ntr-*` containers across all paired workers (`<host>:<id>`).
    pub async fn reap_orphans(&self, active: &HashSet<String>, pending_jobs: &[i64]) {
        for w in &self.workers {
            let Ok(list) = w.owned().await else { continue };
            for c in list {
                let qualified = format!("{}:{}", w.name(), c.id);
                let starting = pending_jobs.iter().any(|j| c.name.contains(&format!("-{j}-")));
                if active.contains(&qualified) || active.contains(&c.id) || starting {
                    continue;
                }
                if c.running {
                    w.stop(&c.id).await;
                }
                w.remove(&c.id).await;
            }
        }
    }
}

fn pack_workspace_base64(dir: &Path) -> Result<String> {
    let mut files = Vec::new();
    fn walk(base: &Path, p: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for e in std::fs::read_dir(p)? {
            let e = e?;
            let path = e.path();
            if path.strip_prefix(base).ok() == Some(Path::new(".git")) {
                continue;
            }
            let ft = e.file_type()?;
            if ft.is_dir() {
                walk(base, &path, out)?;
            } else if ft.is_file() || ft.is_symlink() {
                out.push(path);
            }
        }
        Ok(())
    }
    walk(dir, dir, &mut files)?;
    files.sort();
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(gz);
    tar.follow_symlinks(false);
    for f in &files {
        let rel = f.strip_prefix(dir).expect("inside");
        tar.append_path_with_name(f, rel)?;
    }
    let bytes = tar.into_inner()?.finish()?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Format `<host>:<container_id>` so Neutrino's reaper and DB identify remote containers unambiguously.
pub fn format_remote_container_id(host: &str, container_id: &str) -> String {
    format!("{host}:{container_id}")
}

/// Split `<host>:<container_id>` if present.
pub fn split_remote_container_id(id: &str) -> Option<(&str, &str)> {
    id.split_once(':')
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn worker_mode_parsing() {
        assert_eq!(WorkerMode::from_str("none").unwrap(), WorkerMode::None);
        assert_eq!(WorkerMode::from_str("auto").unwrap(), WorkerMode::Auto);
        assert_eq!(WorkerMode::from_str("mac-studio, m4-mini ").unwrap(), WorkerMode::Hosts(vec!["mac-studio".into(), "m4-mini".into()]));
    }

    #[tokio::test]
    async fn pinned_tls_pool_overflow_workspace_upload_exec_and_rejects_bad_pin() {
        let cert = rcgen::generate_simple_self_signed(vec!["graviton.local".into()]).unwrap();
        let cert_der = cert.cert.der().to_vec();
        let key_der = cert.signing_key.serialize_der();
        let fp: String = ring::digest::digest(&ring::digest::SHA256, &cert_der).as_ref().iter().map(|b| format!("{b:02x}")).collect();

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let srv_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert_der)],
                rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(key_der)),
            )
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(srv_cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let srv_dir = tempfile::tempdir().unwrap();
        let uploaded_ws = Arc::new(std::sync::Mutex::new(Option::<String>::None));
        let uploaded_ws_srv = Arc::clone(&uploaded_ws);
        let ws_root = srv_dir.path().to_path_buf();

        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else { break };
                let acc = acceptor.clone();
                let uws = Arc::clone(&uploaded_ws_srv);
                let ws_base = ws_root.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acc.accept(tcp).await else { return };
                    let (r, mut w) = tokio::io::split(tls);
                    let mut lines = BufReader::new(r).lines();
                    let Ok(Some(first)) = lines.next_line().await else { return };
                    let auth: Value = serde_json::from_str(&first).unwrap();
                    if auth["method"] != "auth" || auth["params"]["token"] != "secret-tok" {
                        let _ = w.write_all(b"{\"type\":\"error\",\"data\":{\"message\":\"bad token\"}}\n").await;
                        return;
                    }
                    let _ = w.write_all(b"{\"type\":\"authenticated\",\"data\":{\"host\":\"studio\"}}\n").await;
                    while let Ok(Some(line)) = lines.next_line().await {
                        let req: Value = serde_json::from_str(&line).unwrap();
                        let resp = match req["method"].as_str().unwrap_or("") {
                            "ping" => json!({"type": "pong", "data": {"protocol": 2}}),
                            "upload_workspace" => {
                                let name = req["params"]["name"].as_str().unwrap().to_string();
                                *uws.lock().unwrap() = Some(name.clone());
                                let p = ws_base.join(&name);
                                std::fs::create_dir_all(&p).unwrap();
                                std::fs::write(p.join("artifact.bin"), b"built-on-remote").unwrap();
                                json!({"type": "workspace_uploaded", "data": {"path": p.display().to_string(), "files": 1, "bytes": 5}})
                            }
                            "run" => json!({"type": "container", "data": {"id": "c-remote-1", "name": "ntr-1", "status": "running"}}),
                            "exec" => {
                                let _ = w.write_all(format!("{}\n", json!({"type": "exec_output", "data": {"stream": "stdout", "data": b"remote-ok\n".to_vec()}})).as_bytes()).await;
                                json!({"type": "exec_exited", "data": {"code": 0}})
                            }
                            "download_artifact" => json!({"type": "artifact_data", "data": {"bytes_base64": base64::engine::general_purpose::STANDARD.encode(b"built-on-remote")}}),
                            "stop" => json!({"type": "container", "data": {"id": "c-remote-1", "name": "ntr-1", "status": "exited"}}),
                            "remove" => json!({"type": "removed", "data": {"id": "c-remote-1"}}),
                            "remove_workspace" => json!({"type": "workspace_removed", "data": {"name": req["params"]["name"]}}),
                            _ => json!({"type": "error", "data": {"message": "unknown"}}),
                        };
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                    }
                });
            }
        });

        let host_cfg = GravitonHost {
            name: "studio".into(),
            address: "127.0.0.1".into(),
            addresses: vec![],
            port,
            service_name: None,
            fingerprint: fp.clone(),
            token: "secret-tok".into(),
            device_id: "dev1".into(),
            host_name: "studio.local".into(),
        };
        let hosts_file = srv_dir.path().join("hosts.json");
        std::fs::write(&hosts_file, serde_json::to_vec(&GravitonHosts { default: None, hosts: vec![host_cfg.clone()] }).unwrap()).unwrap();

        // 1. Pinned fingerprint mismatch MUST be refused.
        let bad = RemoteWorker::new(GravitonHost { fingerprint: "0".repeat(64), ..host_cfg }).unwrap();
        assert!(bad.ping().await.is_err());

        // 2. Pool loads valid host, selects overflow worker, uploads/runs/execs/downloads/cleans up.
        let pool = GravitonPool::load_from(&hosts_file, &WorkerMode::Auto).unwrap().unwrap();
        pool.refresh_health().await;
        let lease = pool.try_acquire_overflow().unwrap();
        assert_eq!(lease.worker.active_jobs(), 1);
        let ws_local = tempfile::tempdir().unwrap();
        std::fs::write(ws_local.path().join("src.txt"), b"hello").unwrap();
        let remote_path = lease.worker.upload_workspace("r9-j1", ws_local.path()).await.unwrap();
        let cid = lease
            .worker
            .start_container(
                &JobBox {
                    name: "ntr-9-1".into(),
                    image: "alpine:3.20".into(),
                    cpus: 2,
                    memory_mib: 1024,
                    workspace: ws_local.path().to_path_buf(),
                    cache_disk: None,
                    cache_mount: None,
                    saveable: false,
                },
                &remote_path,
            )
            .await
            .unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        let code = lease.worker.exec(&cid, "", "echo hi", &[], tx).await.unwrap();
        assert_eq!(code, 0);
        assert_eq!(rx.recv().await.unwrap(), b"remote-ok\n");
        let art = lease.worker.download_artifact("r9-j1", "artifact.bin").await.unwrap();
        assert_eq!(art, b"built-on-remote");
        lease.worker.stop(&cid).await;
        lease.worker.remove(&cid).await;
        lease.worker.remove_workspace("r9-j1").await.unwrap();
        drop(lease);
        assert_eq!(pool.worker("studio").unwrap().active_jobs(), 0);
        assert_eq!(uploaded_ws.lock().unwrap().as_deref(), Some("r9-j1"));
    }
}
