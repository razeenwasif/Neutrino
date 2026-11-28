//! CI on the server: pushes and pull requests become runs of the workflows in
//! `.neutrino/workflows/`, and the scheduler runs their jobs within a fixed
//! budget of CPUs and memory, each in its own container.
//!
//! A job: check the commit out into `runs/<run>/<job>/workspace`, start a
//! container with the workspace shared in, `exec` each step, then stop and
//! remove the container and delete the workspace, whatever happened. Output
//! goes to `runs/<run>/<job>.log`; the database keeps where each step's part
//! starts and ends.

pub(crate) mod build_cache;
mod checkout_cache;
pub mod nexus;
pub mod pool;
pub mod runner;
mod upkeep;
mod vault;
pub(crate) mod workspace;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use futures_util::future::{join_all, try_join_all};
use neutrino_ci::expr::{self, Status};
use neutrino_ci::workflow::{CacheDisk, Service};
use neutrino_ci::{Event, Executor, Step, Workflow};
use neutrino_proto::{CiInfo, FrozenAttachment, LogChunk, ProvenanceKind, Run, RunState, WorkflowFile};
use neutrino_store::{NewJob, NewRun, now};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::{Notify, Semaphore, mpsc, watch};
use tokio::time::Instant;

use crate::Daemon;
use neutrino_git::gix;
pub use runner::{Graviton, Local, Runner};

/// What CI may use on this machine, and where jobs run.
#[derive(Clone)]
pub struct CiOptions {
    pub runner: Runner,
    pub cpus: u32,
    pub memory_mib: u64,
    /// How long a workflow's "minute" is: a minute, except in tests.
    pub minute: Duration,
    /// Caches kept, at most, in MiB; the least recently used go first.
    pub cache_mib: u64,
    /// HTTP build-cache (`sccache` / CAS) disk quota in MiB.
    pub build_cache_mib: u64,
    /// Logs and artifacts of finished runs are kept this many days.
    pub retention_days: u32,
    /// Where nightly database snapshots go (`<state>/backups` when unset).
    pub backup_dir: Option<PathBuf>,
    /// Snapshots kept.
    pub backups_kept: usize,
    /// Days to keep frozen failure VM snapshots before pruning.
    pub snapshot_retention_days: u32,
    /// Maximum disk quota in MiB for frozen failure VM snapshots.
    pub snapshot_quota_mib: u64,
    /// `runs-on: host`: steps as plain processes on this Mac, unisolated.
    /// Off unless the server is started with `--host-executor`.
    pub host: Option<Local>,
    /// `runs-on: nexus`: jobs sent to the Nexus coordinator.
    pub nexus: Option<nexus::Nexus>,
    /// Multi-Mac Graviton CI overflow workers (`none`, `auto`, or host list).
    pub graviton_workers: pool::WorkerMode,
}

impl std::fmt::Debug for CiOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CiOptions {{ runner: {}, cpus: {}, memory_mib: {} }}", self.runner.name(), self.cpus, self.memory_mib)
    }
}

fn detect_host_resources() -> (u32, u64) {
    let cores = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(4);
    #[cfg(target_os = "macos")]
    let mem_mib = {
        use std::ffi::{c_char, c_int, c_void};
        unsafe extern "C" {
            fn sysctlbyname(
                name: *const c_char,
                oldp: *mut c_void,
                oldlenp: *mut usize,
                newp: *mut c_void,
                newlen: usize,
            ) -> c_int;
        }
        let mut bytes: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        let rc = unsafe { sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut bytes).cast::<c_void>(), &raw mut size, std::ptr::null_mut(), 0) };
        if rc == 0 && bytes > 0 { bytes >> 20 } else { 12 * 1024 }
    };
    #[cfg(not(target_os = "macos"))]
    let mem_mib = 12 * 1024u64;
    (cores.saturating_sub(2).max(4), (mem_mib / 2).max(6 * 1024))
}

impl Default for CiOptions {
    fn default() -> Self {
        let (cpus, memory_mib) = detect_host_resources();
        CiOptions {
            runner: Runner::Graviton(Graviton { socket: runner::graviton_socket() }),
            cpus,
            memory_mib,
            minute: Duration::from_secs(60),
            cache_mib: 10 * 1024,
            build_cache_mib: 10 * 1024,
            retention_days: 30,
            backup_dir: None,
            backups_kept: 14,
            snapshot_retention_days: 3,
            snapshot_quota_mib: 10 * 1024,
            host: None,
            nexus: None,
            graviton_workers: pool::WorkerMode::None,
        }
    }
}

struct Active {
    cpus: u32,
    memory_mib: u64,
    cancel: watch::Sender<bool>,
    container: Option<String>,
    services: Vec<String>,
}

const BACKFILL_STARVE_TIMEOUT: Duration = Duration::from_secs(30);
const WORKFLOW_CACHE_CAP: usize = 128;

pub struct Ci {
    options: CiOptions,
    active: Mutex<HashMap<i64, Active>>,
    wake: Notify,
    started: AtomicBool,
    pub(crate) checkout_cache: Option<Arc<checkout_cache::CheckoutCache>>,
    pub(crate) nexus_cache: Option<Arc<nexus::NexusSnapshotCache>>,
    pub(crate) pool: Option<Arc<pool::GravitonPool>>,
    workflow_cache: Mutex<HashMap<(String, String, String), Arc<Workflow>>>,
    first_blocked_since: Mutex<HashMap<i64, Instant>>,
    teardown_sem: Arc<Semaphore>,
    reaping_containers: Arc<Mutex<HashSet<String>>>,
}

/// Log bytes kept in one read of a job's log, at most.
const MAX_LOG_READ: u64 = 256 * 1024;
const WORKFLOW_EXTENSIONS: &[&str] = &[".yml", ".yaml"];

impl Ci {
    pub fn new(options: CiOptions) -> Self {
        Ci {
            options,
            active: Mutex::new(HashMap::new()),
            wake: Notify::new(),
            started: AtomicBool::new(false),
            checkout_cache: None,
            nexus_cache: None,
            pool: None,
            workflow_cache: Mutex::new(HashMap::new()),
            first_blocked_since: Mutex::new(HashMap::new()),
            teardown_sem: Arc::new(Semaphore::new(4)),
            reaping_containers: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn with_state_dir(options: CiOptions, state_dir: &Path) -> Self {
        let pool = match pool::GravitonPool::load_default(&options.graviton_workers) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("couldn't load Graviton worker pool: {e:#}");
                None
            }
        };
        let mut ci = Self::new(options);
        ci.checkout_cache = Some(Arc::new(checkout_cache::CheckoutCache::new(state_dir.join("checkouts"))));
        ci.nexus_cache = Some(Arc::new(nexus::NexusSnapshotCache::new(state_dir.join("nexus-cache"))));
        ci.pool = pool;
        ci
    }

    pub fn runner(&self) -> &Runner {
        &self.options.runner
    }

    fn used(&self) -> (u32, u64) {
        let a = self.active.lock().unwrap();
        (a.values().map(|j| j.cpus).sum(), a.values().map(|j| j.memory_mib).sum())
    }
}

/// The `neutrino` context of a run, from what the database keeps.
fn run_context(run: &Run) -> Value {
    let mut v = json!({
        "event": run.event,
        "sha": run.sha,
        "repository": run.repo,
        "run_number": run.number,
        "run_id": run.id,
        "workflow": run.name,
    });
    let o = v.as_object_mut().expect("object");
    if let Some(b) = &run.branch {
        o.insert("branch".into(), json!(b));
        o.insert("ref".into(), json!(format!("refs/heads/{b}")));
    }
    if let Some(n) = run.pull {
        o.insert("pull_request".into(), json!(n));
        o.insert("ref".into(), json!(format!("refs/pull/{n}/head")));
    }
    v
}

fn step_names(job: &neutrino_ci::Job, cx: &expr::Context) -> Vec<String> {
    job.steps
        .iter()
        .map(|s| match &s.name {
            Some(n) => expr::interpolate(n, cx).unwrap_or_else(|_| n.clone()),
            None => s.label(),
        })
        .collect()
}

fn env_list(map: &Map<String, Value>) -> Value {
    Value::Object(map.clone())
}

impl Daemon {
    fn ci(&self) -> Result<&Ci> {
        self.server_only()?;
        self.ci.as_ref().context("CI isn't running on this daemon")
    }

    fn runs_dir(&self) -> PathBuf {
        self.state_dir.join("runs")
    }

    fn job_paths(&self, run: i64, key: &str) -> (PathBuf, PathBuf) {
        let dir = self.runs_dir().join(run.to_string());
        (dir.join(key).join("workspace"), dir.join(format!("{key}.log")))
    }

    fn runs_changed(&self, repo: &str) {
        self.watchers.notify(neutrino_proto::RepoEvent { repo: repo.into(), kind: "runs".into() });
    }

    /// Every workflow file at `rev`, parsed.
    fn workflows_at(&self, repo: &gix::Repository, rev: &str) -> Result<Vec<(String, Result<Workflow, neutrino_ci::Error>)>> {
        let files = neutrino_git::forge::files_at(repo, rev, neutrino_ci::WORKFLOW_DIR, WORKFLOW_EXTENSIONS)?;
        Ok(files
            .into_iter()
            .map(|(name, bytes)| {
                let parsed = std::str::from_utf8(&bytes).map_err(|_| neutrino_ci::Error::new(format!("{name} isn't UTF-8"))).and_then(|s| Workflow::parse(&name, s));
                (name, parsed)
            })
            .collect())
    }

    /// Create one run of a workflow. A workflow that doesn't parse becomes a
    /// failed run that says why.
    #[allow(clippy::too_many_arguments)]
    fn create_run(
        &self,
        repo: &str,
        file: &str,
        parsed: Result<Workflow, neutrino_ci::Error>,
        event: &str,
        branch: Option<&str>,
        sha: &str,
        pull: Option<u32>,
        changed: Option<&[String]>,
    ) -> Result<i64> {
        let store = self.store()?;
        let mut new = NewRun {
            repo: repo.into(),
            workflow: file.into(),
            name: file.into(),
            event: event.into(),
            branch: branch.map(String::from),
            sha: sha.into(),
            pull,
            ..Default::default()
        };
        let wf = match parsed {
            Ok(wf) => wf,
            Err(e) => {
                new.error = Some(e.0);
                return store.create_run(&new, &[]);
            }
        };
        new.name = wf.name.clone();
        new.warnings = wf.warnings.clone();
        let probe = Run {
            id: 0,
            repo: repo.into(),
            number: 0,
            workflow: file.into(),
            name: wf.name.clone(),
            event: event.into(),
            branch: branch.map(String::from),
            sha: sha.into(),
            pull,
            state: RunState::Queued,
            error: None,
            created_at: 0,
            started_at: None,
            finished_at: None,
        };
        let vars = store.variables_for(repo, "")?;
        let base = expr::Context::default()
            .with("neutrino", run_context(&probe))
            .with("env", json!(wf.env))
            .with("vars", Value::Object(vars.into_iter().map(|(k, v)| (k, json!(v))).collect()));
        let planned = match neutrino_ci::plan(&wf, &base) {
            Ok(p) => p,
            Err(e) => {
                new.error = Some(format!("{file}: {e}"));
                return store.create_run(&new, &[]);
            }
        };
        let group = match &wf.concurrency {
            Some(c) => match expr::interpolate(&c.group, &base) {
                Ok(g) => Some((g, c.cancel_in_progress)),
                Err(e) => {
                    new.error = Some(format!("{file}: concurrency: {e}"));
                    return store.create_run(&new, &[]);
                }
            },
            None => None,
        };
        new.concurrency = group.as_ref().map(|(g, _)| g.clone());
        let jobs: Vec<NewJob> = planned
            .iter()
            .map(|p| {
                let def = wf.jobs.iter().find(|j| j.id == p.job_id).expect("planned from this workflow");
                let cx = base.clone().with("matrix", Value::Object(p.matrix.clone()));
                NewJob {
                    key: p.key.clone(),
                    job_id: p.job_id.clone(),
                    name: p.name.clone(),
                    matrix: Value::Object(p.matrix.clone()).to_string(),
                    needs: p.needs.clone(),
                    executor: def.runs_on.name().into(),
                    image: def.image.as_ref().map(|i| expr::interpolate(i, &cx).unwrap_or_else(|_| i.clone())),
                    // Services share the job's budget.
                    cpus: def.cpus + def.services.iter().map(|s| s.cpus).sum::<u32>(),
                    memory_mib: def.memory_mib + def.services.iter().map(|s| s.memory_mib).sum::<u64>(),
                    steps: step_names(def, &cx),
                    environment: def.environment.as_ref().map(|e| expr::interpolate(e, &cx).unwrap_or_else(|_| e.clone())),
                    concurrency: def.concurrency.as_ref().map(|c| expr::interpolate(&c.group, &cx).unwrap_or_else(|_| c.group.clone())),
                }
            })
            .collect();
        let id = store.create_run(&new, &jobs)?;
        if let Some(files) = changed
            && wf.jobs.iter().any(|j| !j.paths.is_empty() || !j.paths_ignore.is_empty())
        {
            if let Ok(detail) = store.run_detail(id) {
                let mut any_skipped = false;
                for rj in &detail.jobs {
                    let jid = planned.iter().find(|p| p.key == rj.key).map(|p| p.job_id.as_str()).unwrap_or(&rj.key);
                    if let Some(def) = wf.jobs.iter().find(|j| j.id == jid)
                        && (!def.paths.is_empty() || !def.paths_ignore.is_empty())
                        && !neutrino_ci::paths_match(files, &def.paths, &def.paths_ignore)
                    {
                        let _ = store.finish_job(rj.id, RunState::Skipped, Some("skipped by paths filter"));
                        let (_, log_path) = self.job_paths(id, &rj.key);
                        write_note_sync(&log_path, "skipped: changed files did not match job paths filter");
                        any_skipped = true;
                    }
                }
                if any_skipped {
                    let _ = store.settle_run(id);
                }
            }
        }
        // A new run in a group that cancels in progress stops the ones before it.
        if let Some((g, true)) = &group {
            for older in store.runs_in_group(repo, g, id)?.into_iter().filter(|o| *o < id) {
                let _ = self.cancel(repo, older);
            }
        }
        Ok(id)
    }

    /// The files changed from `from` to `to` (both sides of a rename), for
    /// `paths` filters; `None` when there's nothing to compare with.
    pub(crate) fn changed_files(&self, repo_id: &str, from: &str, to: &str) -> Option<Vec<String>> {
        if from.bytes().all(|b| b == b'0') {
            return None;
        }
        let repo = neutrino_git::local(&self.registry.get(repo_id).ok()?);
        let files = neutrino_git::forge::compare(&repo, from, to).ok()?;
        Some(files.into_iter().flat_map(|f| std::iter::once(f.path).chain(f.old_path)).collect())
    }

    /// Start the runs an event triggers. Returns their ids. `changed` is what
    /// the event changed, for `paths` filters.
    pub(crate) fn trigger(&self, repo_id: &str, event: &Event, changed: Option<&[String]>) -> Vec<i64> {
        let Some(ci) = self.ci.as_ref() else { return Vec::new() };
        let Ok(repo) = self.registry.get(repo_id).map(|r| neutrino_git::local(&r)) else { return Vec::new() };
        let files = match self.workflows_at(&repo, event.sha()) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("can't read workflows in {repo_id} at {}: {e:#}", event.sha());
                return Vec::new();
            }
        };
        let pull = match event {
            Event::PullRequest { number, .. } => Some(*number),
            _ => None,
        };
        let branch = match event {
            Event::Push { name, .. } => name.strip_prefix("refs/heads/").or(name.strip_prefix("refs/tags/")),
            _ => event.branch(),
        };
        let mut ids = Vec::new();
        for (file, parsed) in files {
            match &parsed {
                Ok(wf) if !wf.triggered_by_changes(event, changed) => continue,
                // A broken file shows up on pushes and pull requests, where you'd look.
                Err(_) if matches!(event, Event::Dispatch { .. }) => continue,
                _ => {}
            }
            match self.create_run(repo_id, &file, parsed, event.kind(), branch, event.sha(), pull, changed) {
                Ok(id) => ids.push(id),
                Err(e) => eprintln!("can't create a run of {file} in {repo_id}: {e:#}"),
            }
        }
        if !ids.is_empty() {
            self.runs_changed(repo_id);
            ci.wake.notify_one();
        }
        ids
    }

    pub(crate) fn dispatch(&self, repo_id: &str, file: &str, branch: &str) -> Result<i64> {
        let ci = self.ci()?;
        let repo = neutrino_git::local(&self.registry.get(repo_id)?);
        let sha = neutrino_git::forge::branch_tip(&repo, branch)?.to_string();
        let (name, parsed) = self
            .workflows_at(&repo, &sha)?
            .into_iter()
            .find(|(n, _)| n == file || n.trim_end_matches(".yml").trim_end_matches(".yaml") == file)
            .with_context(|| format!("there's no {file} in {} on {branch}", neutrino_ci::WORKFLOW_DIR))?;
        let wf = parsed.map_err(|e| anyhow::anyhow!("{e}"))?;
        if !wf.on.dispatch {
            bail!("{name} can't be started by hand; add workflow_dispatch to its on:");
        }
        let id = self.create_run(repo_id, &name, Ok(wf), "workflow_dispatch", Some(branch), &sha, None, None)?;
        self.runs_changed(repo_id);
        ci.wake.notify_one();
        Ok(id)
    }

    pub(crate) fn rerun(&self, repo_id: &str, id: i64) -> Result<i64> {
        let ci = self.ci()?;
        let old = self.store()?.run(id)?;
        if old.repo != repo_id {
            bail!("run {id} isn't in {repo_id}");
        }
        let repo = neutrino_git::local(&self.registry.get(repo_id)?);
        let parsed = self
            .workflows_at(&repo, &old.sha)?
            .into_iter()
            .find(|(n, _)| *n == old.workflow)
            .map(|(_, p)| p)
            .with_context(|| format!("{} isn't in that commit any more", old.workflow))?;
        let new = self.create_run(repo_id, &old.workflow, parsed, &old.event, old.branch.as_deref(), &old.sha, old.pull, None)?;
        self.runs_changed(repo_id);
        ci.wake.notify_one();
        Ok(new)
    }

    pub(crate) fn cancel(&self, repo_id: &str, id: i64) -> Result<()> {
        let ci = self.ci()?;
        let store = self.store()?;
        let run = store.run(id)?;
        if run.repo != repo_id {
            bail!("run {id} isn't in {repo_id}");
        }
        if run.state.finished() {
            bail!("run {} has already finished", run.number);
        }
        for job in store.cancel_run(id)? {
            if let Some(a) = ci.active.lock().unwrap().get(&job) {
                let _ = a.cancel.send(true);
            }
        }
        self.runs_changed(repo_id);
        Ok(())
    }

    pub(crate) fn workflow_files(&self, repo_id: &str, branch: &str) -> Result<Vec<WorkflowFile>> {
        let repo = neutrino_git::local(&self.registry.get(repo_id)?);
        let sha = neutrino_git::forge::branch_tip(&repo, branch)?.to_string();
        Ok(self
            .workflows_at(&repo, &sha)?
            .into_iter()
            .map(|(file, parsed)| match parsed {
                Ok(wf) => {
                    let mut triggers = Vec::new();
                    if wf.on.push.is_some() {
                        triggers.push("push".into());
                    }
                    if wf.on.pull_request.is_some() {
                        triggers.push("pull_request".into());
                    }
                    if wf.on.dispatch {
                        triggers.push("workflow_dispatch".into());
                    }
                    if !wf.on.schedule.is_empty() {
                        triggers.push("schedule".into());
                    }
                    WorkflowFile { file, name: Some(wf.name), triggers, jobs: wf.jobs.iter().map(|j| j.id.clone()).collect(), error: None, warnings: wf.warnings }
                }
                Err(e) => WorkflowFile { file, name: None, triggers: vec![], jobs: vec![], error: Some(e.0), warnings: vec![] },
            })
            .collect())
    }

    pub(crate) fn job_log(&self, repo_id: &str, job: i64, offset: u64) -> Result<LogChunk> {
        let store = self.store()?;
        let j = store.job(job)?;
        let run = store.run(j.run)?;
        if run.repo != repo_id {
            bail!("job {job} isn't in {repo_id}");
        }
        let (_, log) = self.job_paths(j.run, &j.key);
        let (text, next, at_eof) = workspace::read_log_chunk(&log, offset, MAX_LOG_READ)?;
        let done = j.state.finished() && at_eof;
        Ok(LogChunk { job, offset, text, next, done })
    }

    /// Part of an artifact. Only files recorded as a run's artifacts are served.
    pub(crate) fn artifact_chunk(&self, repo_id: &str, run: i64, path: &str, offset: u64) -> Result<neutrino_proto::ArtifactChunk> {
        use base64::Engine as _;
        use std::io::{Read, Seek, SeekFrom};
        let store = self.store()?;
        if store.run(run)?.repo != repo_id {
            bail!("run {run} isn't in {repo_id}");
        }
        let artifact = store
            .artifacts(run)?
            .into_iter()
            .find(|a| format!("{}/{}", a.job, a.path) == path || a.path == path)
            .with_context(|| format!("run {run} has no artifact {path}"))?;
        workspace::validate_rel_path(&artifact.job)?;
        workspace::validate_rel_path(&artifact.path)?;
        let artifacts_root = self.state_dir.join("artifacts");
        let file = artifacts_root.join(run.to_string()).join(&artifact.job).join(&artifact.path);
        let canon_root = artifacts_root.canonicalize().with_context(|| format!("{path} is unavailable"))?;
        let canon_file = file.canonicalize().with_context(|| format!("{path} is unavailable"))?;
        if !canon_file.starts_with(&canon_root) {
            bail!("artifact {path} escapes artifacts directory");
        }
        let days = self.ci()?.options.retention_days;
        let mut f = std::fs::File::open(&canon_file).with_context(|| format!("{path} is gone (logs and artifacts are kept {days} days)"))?;
        let size = f.metadata()?.len();
        f.seek(SeekFrom::Start(offset.min(size)))?;
        let mut buf = Vec::new();
        f.take(512 * 1024).read_to_end(&mut buf)?;
        let next = offset.min(size) + buf.len() as u64;
        Ok(neutrino_proto::ArtifactChunk { path: path.into(), offset, size, data: base64::engine::general_purpose::STANDARD.encode(&buf), done: next >= size })
    }

    pub(crate) async fn ci_info(&self) -> Result<CiInfo> {
        let ci = self.ci()?;
        let (used_cpus, used_memory_mib) = ci.used();
        let ping = ci.options.runner.ping().await;
        let queued = self.store()?.queued_jobs()?.len() as u32;
        Ok(CiInfo {
            graviton: ping.is_ok(),
            graviton_error: ping.err().map(|e| format!("{e:#}")),
            budget_cpus: ci.options.cpus,
            budget_memory_mib: ci.options.memory_mib,
            used_cpus,
            used_memory_mib,
            running: ci.active.lock().unwrap().len() as u32,
            queued,
            host: ci.options.host.is_some(),
            nexus: ci.options.nexus.as_ref().map(|n| n.url.clone()),
        })
    }

    // -----------------------------------------------------------------------
    // The scheduler
    // -----------------------------------------------------------------------

    /// Start the scheduler and the reaper. Needs the Tokio runtime.
    pub(crate) fn start_ci(self: &Arc<Self>) {
        let Some(ci) = self.ci.as_ref() else { return };
        if ci.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let this = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(e) = this.build_cache.ensure_started().await {
                eprintln!("build cache proxy failed to start: {e:#}");
            }
            this.recover().await;
            this.reap().await;
            let mut last_reap = Instant::now();
            let mut last_prune: Option<Instant> = None;
            let mut last_minute = neutrino_store::now().div_euclid(60);
            loop {
                // Schedules, once per minute of wall-clock time.
                let minute = neutrino_store::now().div_euclid(60);
                if minute != last_minute {
                    last_minute = minute;
                    let t = Arc::clone(&this);
                    let _ = tokio::task::spawn_blocking(move || t.fire_schedules(minute * 60)).await;
                }
                if last_prune.is_none_or(|t| t.elapsed() >= Duration::from_secs(3600)) {
                    last_prune = Some(Instant::now());
                    let t = Arc::clone(&this);
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = t.prune() {
                            eprintln!("CI upkeep: {e:#}");
                        }
                        if t.backup_due() {
                            match t.backup_now() {
                                Ok(p) => eprintln!("database snapshot: {}", p.display()),
                                Err(e) => eprintln!("database snapshot failed: {e:#}"),
                            }
                            t.maintain_repos();
                        }
                    })
                    .await;
                }
                if let Err(e) = this.schedule() {
                    eprintln!("CI scheduler: {e:#}");
                }
                let ci = this.ci.as_ref().expect("checked");
                tokio::select! {
                    _ = ci.wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
                if last_reap.elapsed() >= Duration::from_secs(60) {
                    if let Some(pool) = &this.ci.as_ref().expect("checked").pool {
                        pool.refresh_health().await;
                    }
                    this.reap().await;
                    last_reap = Instant::now();
                    let t = Arc::clone(&this);
                    let _ = tokio::task::spawn_blocking(move || t.mirror_upkeep()).await;
                }
            }
        });
    }

    /// After a restart, jobs marked running lost their runner: try each once more.
    async fn recover(self: &Arc<Self>) {
        let Ok(store) = self.store() else { return };
        let ci = self.ci.as_ref().expect("server");
        for (job, container, attempt) in store.running_jobs().unwrap_or_default() {
            if !container.is_empty() {
                if let Some((host, cid)) = pool::split_remote_container_id(&container) {
                    if let Some(w) = ci.pool.as_ref().and_then(|p| p.worker(host)) {
                        w.stop(cid).await;
                        w.remove(cid).await;
                    }
                } else {
                    ci.options.runner.stop(&container).await;
                    ci.options.runner.remove(&container).await;
                }
            }
            let Ok(j) = store.job(job) else { continue };
            let (_, log) = self.job_paths(j.run, &j.key);
            let note = if attempt < 2 { "the runner was lost (neutrinod restarted); trying again" } else { "the runner was lost again; giving up" };
            append_note(&log, note).await;
            if attempt < 2 {
                let _ = store.requeue_job(job);
            } else {
                let _ = store.finish_job(job, RunState::Failure, Some("runner lost"));
                let _ = store.settle_run(j.run);
            }
            if let Ok(run) = store.run(j.run) {
                self.runs_changed(&run.repo);
            }
        }
    }

    /// Remove containers and workspaces no live job owns.
    async fn reap(self: &Arc<Self>) {
        let Some(ci) = self.ci.as_ref() else { return };
        let live: Vec<String> = ci.active.lock().unwrap().values().flat_map(|a| a.container.iter().chain(a.services.iter()).cloned().collect::<Vec<_>>()).collect();
        let pending_names: Vec<i64> = ci.active.lock().unwrap().keys().copied().collect();
        let reaping: Vec<String> = ci.reaping_containers.lock().unwrap().iter().cloned().collect();
        if let Ok(owned) = ci.options.runner.owned().await {
            for c in owned {
                // A job that's starting has no container id yet, but its name says whose it is.
                let starting = pending_names.iter().any(|j| c.name.contains(&format!("-{j}-")));
                if live.contains(&c.id) || starting || reaping.contains(&c.id) {
                    continue;
                }
                eprintln!("CI reaper: removing {}", c.name);
                ci.options.runner.stop(&c.id).await;
                ci.options.runner.remove(&c.id).await;
            }
        }
        if let Some(pool) = &ci.pool {
            let mut active_set: HashSet<String> = live.into_iter().collect();
            active_set.extend(reaping);
            pool.reap_orphans(&active_set, &pending_names).await;
        }
        let dir = self.runs_dir();
        let active_runs: Vec<i64> = {
            let store = self.store().ok();
            pending_names.iter().filter_map(|j| store.and_then(|s| s.job(*j).ok()).map(|j| j.run)).collect()
        };
        let _ = tokio::task::spawn_blocking(move || {
            let Ok(runs) = std::fs::read_dir(&dir) else { return };
            for run in runs.flatten() {
                let id: i64 = run.file_name().to_string_lossy().parse().unwrap_or(-1);
                if active_runs.contains(&id) {
                    continue;
                }
                let Ok(jobs) = std::fs::read_dir(run.path()) else { continue };
                for job in jobs.flatten() {
                    if job.file_type().is_ok_and(|t| t.is_dir()) {
                        let _ = workspace::remove_tree(&job.path());
                    }
                }
            }
        })
        .await;
    }

    fn cached_workflow(&self, repo_name: &str, sha: &str, file: &str) -> Option<Arc<Workflow>> {
        let ci = self.ci.as_ref()?;
        let key = (repo_name.to_string(), sha.to_string(), file.to_string());
        if let Some(hit) = ci.workflow_cache.lock().unwrap().get(&key).cloned() {
            return Some(hit);
        }
        let repo = self.registry.get(repo_name).ok().map(|r| neutrino_git::local(&r))?;
        let wf = self.workflows_at(&repo, sha).ok()?.into_iter().find(|(n, _)| *n == file)?.1.ok()?;
        let arc = Arc::new(wf);
        let mut cache = ci.workflow_cache.lock().unwrap();
        if cache.len() >= WORKFLOW_CACHE_CAP {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&arc));
        Some(arc)
    }

    /// Start every queued job whose turn it is, ordering critical-path jobs first
    /// within each run and backfilling smaller jobs around blocked head-of-line jobs
    /// until starvation threshold (`BACKFILL_STARVE_TIMEOUT`).
    fn schedule(self: &Arc<Self>) -> Result<()> {
        let store = self.store()?;
        let ci = self.ci.as_ref().expect("server");
        struct Candidate {
            q: neutrino_store::QueuedJob,
            run: Run,
            def: neutrino_ci::Job,
            cx: expr::Context,
            cpus: u32,
            memory_mib: u64,
            est_dur_secs: u64,
            input_digest: Option<String>,
        }

        let queued = store.queued_jobs()?;
        let queued_ids: HashSet<i64> = queued.iter().map(|q| q.id).collect();
        ci.first_blocked_since.lock().unwrap().retain(|id, _| queued_ids.contains(id));

        let mut candidates: Vec<Candidate> = Vec::new();
        for q in queued {
            let states: HashMap<String, RunState> = store.job_states(q.run)?.into_iter().collect();
            if q.needs.iter().any(|n| !states.get(n).is_some_and(|s| s.finished())) {
                continue;
            }
            let run = store.run(q.run)?;
            let Some(wf) = self.cached_workflow(&run.repo, &run.sha, &run.workflow) else {
                store.finish_job(q.id, RunState::Failure, Some("the workflow file can't be read at this commit any more"))?;
                self.settled(q.run, &run.repo);
                continue;
            };
            let Some(def) = wf.jobs.iter().find(|j| j.id == q.job_id).cloned() else {
                store.finish_job(q.id, RunState::Failure, Some("the job isn't in the workflow any more"))?;
                self.settled(q.run, &run.repo);
                continue;
            };

            // What the jobs it needs did, by job id (a matrix fails if any entry did).
            let mut needs = Map::new();
            let mut status = Status::default();
            for n in &q.needs {
                let state = states.get(n).copied().unwrap_or(RunState::Skipped);
                status.failed |= state == RunState::Failure;
                status.cancelled |= state == RunState::Cancelled;
                let job_id = n.rsplit_once('-').filter(|(base, i)| i.parse::<u32>().is_ok() && wf.jobs.iter().any(|j| j.id == *base)).map(|(b, _)| b).unwrap_or(n);
                let entry = needs.entry(job_id.to_string()).or_insert_with(|| json!({ "result": "success" }));
                if state != RunState::Success && entry["result"] == "success" {
                    entry["result"] = json!(state.name());
                }
            }
            let matrix: Value = serde_json::from_str(&q.matrix).unwrap_or(json!({}));
            let mut cx = expr::Context::default()
                .with("neutrino", run_context(&run))
                .with("matrix", matrix)
                .with("needs", Value::Object(needs))
                .with("env", json!(wf.env));
            cx.status = status;
            let go = match &def.condition {
                Some(c) => match c.holds(&cx) {
                    Ok(b) => b,
                    Err(e) => {
                        store.finish_job(q.id, RunState::Failure, Some(&format!("if: {e}")))?;
                        self.settled(q.run, &run.repo);
                        continue;
                    }
                },
                None => !status.failed && !status.cancelled,
            };
            if !go {
                store.finish_job(q.id, RunState::Skipped, None)?;
                self.settled(q.run, &run.repo);
                continue;
            }
            // Concurrency: an older run in the same group goes first, and a
            // job's group runs one job at a time.
            if let Some(g) = &q.run_concurrency
                && store.runs_in_group(&run.repo, g, q.run)?.into_iter().any(|o| o < q.run)
            {
                continue;
            }
            if let Some(g) = &q.concurrency
                && store.job_group_busy(&run.repo, g, q.id)?
            {
                continue;
            }
            // Environments: which branches may deploy, and whether someone has to say yes.
            if let Some(env) = &q.environment
                && let Some(e) = store.environment(&run.repo, env)?
            {
                    let allowed = e.branches.is_empty() || run.branch.as_deref().is_some_and(|b| e.branches.iter().any(|p| neutrino_ci::glob(p, b)));
                    if !allowed {
                        let why = format!("{} can't deploy to {env}; only {} can", run.branch.as_deref().unwrap_or("this ref"), e.branches.join(", "));
                        store.finish_job(q.id, RunState::Failure, Some(&why))?;
                        self.settled(q.run, &run.repo);
                        continue;
                    }
                    if e.require_approval && q.approved_by.is_none() {
                        store.set_waiting(q.id)?;
                        self.runs_changed(&run.repo);
                        let job_name = store.job(q.id).map(|j| j.name).unwrap_or_else(|_| q.key.clone());
                        self.notify(
                            "approval",
                            format!("{env} needs your approval"),
                            format!("{} run {} wants to deploy {job_name} from {} ({})", run.name, run.number, run.branch.as_deref().unwrap_or("a commit"), run.repo),
                            &run.repo,
                            Some(run.id),
                            run.pull,
                        );
                        continue;
                    }
            }
            let unavailable = match def.runs_on {
                Executor::Graviton => None,
                Executor::Host if ci.options.host.is_none() => {
                    Some("this server doesn't run host jobs; they run unisolated on the server, so start neutrinod with --host-executor to allow them")
                }
                Executor::Nexus if ci.options.nexus.is_none() => Some("this server can't reach Nexus; start neutrinod with --nexus-token-file"),
                _ => None,
            };
            if let Some(why) = unavailable {
                store.finish_job(q.id, RunState::Failure, Some(why))?;
                self.settled(q.run, &run.repo);
                continue;
            }
            if def.runs_on != Executor::Graviton && !def.services.is_empty() {
                store.finish_job(q.id, RunState::Failure, Some("services run only beside graviton jobs"))?;
                self.settled(q.run, &run.repo);
                continue;
            }
            let repo_memoize = store.get_repo_ci_memoize(&run.repo).unwrap_or(false);
            let memoize_enabled = def.memoize.or(wf.memoize).unwrap_or(repo_memoize);
            let input_digest = if job_is_memoizable(&def, &wf, true) {
                let eff_image = def.image.as_deref().map(|i| expr::interpolate(i, &cx).unwrap_or_else(|_| i.to_string())).unwrap_or_default();
                let digest = self.compute_job_input_digest(&run, &q, &wf, &def, &eff_image);
                if let Some(ref d) = digest {
                    let _ = store.set_job_input_digest(q.id, d);
                    if memoize_enabled
                        && let Ok(Some((rec, from_job))) = store.find_memoized_provenance(&run.repo, d)
                        && crate::provenance::verify_provenance_record(&rec).is_ok()
                    {
                        let (_, log_path) = self.job_paths(q.run, &q.key);
                        write_note_sync(&log_path, &format!("memoized from job #{from_job} (verified Ed25519 provenance {d})"));
                        let _ = store.mark_job_memoized(q.id, from_job);
                        store.finish_job(q.id, RunState::Success, None)?;
                        self.settled(q.run, &run.repo);
                        continue;
                    }
                }
                digest
            } else {
                None
            };
            // A Nexus job runs on another machine: its resources are Nexus's to
            // place, so it neither needs nor takes this machine's CI budget.
            let (cpus, memory_mib) = if def.runs_on == Executor::Nexus { (0, 0) } else { (q.cpus, q.memory_mib) };
            if cpus > ci.options.cpus || memory_mib > ci.options.memory_mib {
                let why = format!(
                    "it asks for {} CPUs and {} MiB, more than CI's budget on this machine ({} CPUs, {} MiB)",
                    q.cpus, q.memory_mib, ci.options.cpus, ci.options.memory_mib
                );
                store.finish_job(q.id, RunState::Failure, Some(&why))?;
                self.settled(q.run, &run.repo);
                continue;
            }
            let est_dur_secs = store.avg_job_duration_secs(&run.repo, &run.workflow, &q.job_id).ok().flatten().unwrap_or(0);
            candidates.push(Candidate { q, run, def, cx, cpus, memory_mib, est_dur_secs, input_digest });
        }

        // Longest Processing Time (LPT) within each run so critical-path jobs launch first,
        // while keeping older runs prioritized ahead of newer runs and breaking ties by job ID.
        candidates.sort_by(|a, b| a.q.run.cmp(&b.q.run).then_with(|| b.est_dur_secs.cmp(&a.est_dur_secs)).then_with(|| a.q.id.cmp(&b.q.id)));

        let now_inst = Instant::now();
        let mut reserved_cpus = 0u32;
        let mut reserved_mem = 0u64;
        let mut started_job_groups: HashSet<(String, String)> = HashSet::new();

        for c in candidates {
            if let Some(g) = &c.q.concurrency
                && started_job_groups.contains(&(c.run.repo.clone(), g.clone()))
            {
                continue;
            }
            let (used_cpus, used_mem) = ci.used();
            let fits = used_cpus + reserved_cpus + c.cpus <= ci.options.cpus && used_mem + reserved_mem + c.memory_mib <= ci.options.memory_mib;
            let remote_lease = if !fits && c.def.runs_on == Executor::Graviton && c.def.services.is_empty() {
                ci.pool.as_ref().and_then(|p| p.try_acquire_overflow())
            } else {
                None
            };
            if !fits && remote_lease.is_none() {
                let mut blocked = ci.first_blocked_since.lock().unwrap();
                let since = *blocked.entry(c.q.id).or_insert(now_inst);
                if now_inst.saturating_duration_since(since) >= BACKFILL_STARVE_TIMEOUT {
                    // Starvation guard: reserve capacity so smaller jobs behind it cannot starve it indefinitely.
                    reserved_cpus = reserved_cpus.saturating_add(c.cpus);
                    reserved_mem = reserved_mem.saturating_add(c.memory_mib);
                }
                continue;
            }
            ci.first_blocked_since.lock().unwrap().remove(&c.q.id);
            if let Some(g) = &c.q.concurrency {
                started_job_groups.insert((c.run.repo.clone(), g.clone()));
            }
            let name = format!("{}{}-{}-{}", runner::CONTAINER_PREFIX, c.q.run, c.q.id, c.q.attempt);
            store.start_job(c.q.id, &name)?;
            let (cancel, cancelled) = watch::channel(false);
            let (slot_cpus, slot_mem) = if remote_lease.is_some() { (0, 0) } else { (c.cpus, c.memory_mib) };
            ci.active
                .lock()
                .unwrap()
                .insert(c.q.id, Active { cpus: slot_cpus, memory_mib: slot_mem, cancel, container: None, services: Vec::new() });
            self.runs_changed(&c.run.repo);
            let this = Arc::clone(self);
            let q = c.q;
            let run = c.run;
            let def = c.def;
            let cx = c.cx;
            let input_digest = c.input_digest;
            tokio::spawn(async move {
                let repo = run.repo.clone();
                let job = q.id;
                if let Err(e) = this.execute(run, q, def, cx, name, input_digest, remote_lease, cancelled).await {
                    eprintln!("CI job {job}: {e:#}");
                    if let Ok(store) = this.store() {
                        let _ = store.finish_job(job, RunState::Failure, Some(&format!("{e:#}")));
                    }
                }
                let ci = this.ci.as_ref().expect("server");
                if ci.active.lock().unwrap().remove(&job).is_some() {
                    if let Ok(j) = this.store().and_then(|s| s.job(job)) {
                        this.settled(j.run, &repo);
                    }
                    ci.wake.notify_one();
                }
            });
        }
        Ok(())
    }

    fn settled(self: &Arc<Self>, run: i64, repo: &str) {
        if let Ok(store) = self.store() {
            let before = store.run(run).map(|r| r.state).ok();
            if let (Ok(RunState::Failure), Some(b)) = (store.settle_run(run), before) {
                if !b.finished() {
                    if let Ok(r) = store.run(run) {
                        let at = match (r.pull, &r.branch) {
                            (Some(n), _) => format!("pull request #{n}"),
                            (None, Some(b)) => b.clone(),
                            _ => r.sha.chars().take(7).collect(),
                        };
                        self.notify("failure", format!("{} failed", r.name), format!("{repo} · {at} · run {}", r.number), repo, Some(run), r.pull);
                    }
                }
            }
        }
        self.runs_changed(repo);
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(
        self: &Arc<Self>,
        run: Run,
        q: neutrino_store::QueuedJob,
        def: neutrino_ci::Job,
        mut cx: expr::Context,
        name: String,
        input_digest: Option<String>,
        remote_lease: Option<pool::RemoteLease>,
        mut cancelled: watch::Receiver<bool>,
    ) -> Result<()> {
        let store = self.store()?;
        let ci = self.ci.as_ref().expect("server");
        if def.runs_on == Executor::Nexus {
            return self.execute_nexus(run, q, def, cx, cancelled).await;
        }
        let runner = if let Some(ref lease) = remote_lease {
            Runner::Remote(Arc::clone(&lease.worker))
        } else {
            match def.runs_on {
                Executor::Host => Runner::Local(ci.options.host.clone().expect("checked when scheduled")),
                _ => ci.options.runner.clone(),
            }
        };
        let (workspace, log_path) = self.job_paths(run.id, &q.key);
        let scratch = workspace.parent().map(Path::to_path_buf).unwrap_or_else(|| workspace.clone());
        let rm_scratch = |p: PathBuf| async move {
            let _ = tokio::task::spawn_blocking(move || workspace::remove_tree(&p)).await;
        };
        rm_scratch(scratch.clone()).await;
        tokio::fs::create_dir_all(&scratch).await?;
        let mut log = Log::open(&log_path).await?;
        if q.attempt > 1 {
            log.note(&format!("attempt {}", q.attempt)).await?;
        }

        // Secrets and variables for this repo and environment (fast local read, done before
        // parallel checkout + service VM boot so service env vars can use secrets/vars).
        let env_name = q.environment.clone().unwrap_or_default();
        let secrets = match self.secrets_for_job(&run.repo, &env_name) {
            Ok(s) => s,
            Err(e) => {
                log.note(&format!("can't open this job's secrets: {e:#}")).await?;
                store.finish_job(q.id, RunState::Failure, Some("secrets unavailable"))?;
                rm_scratch(scratch).await;
                return Ok(());
            }
        };
        log.masker = Some(neutrino_vault::Masker::new(secrets.iter().map(|(_, v)| v.as_str())));
        let vars = store.variables_for(&run.repo, &env_name)?;
        let mut base_cx = cx
            .clone()
            .with("vars", Value::Object(vars.iter().map(|(k, v)| (k.clone(), json!(v))).collect()));
        base_cx.root = Some(workspace.clone());
        cx = base_cx
            .clone()
            .with("secrets", Value::Object(secrets.iter().map(|(k, v)| (k.clone(), json!(v))).collect()));
        if let Some(e) = &q.environment {
            log.note(&format!("deploying to {e}{}", q.approved_by.as_ref().map(|b| format!(", approved by {b}")).unwrap_or_default())).await?;
        }

        // Overlap checkout (via APFS singleflight cache) with starting all service containers in parallel.
        log.note(&format!("checking out {} ({})", &run.sha[..run.sha.len().min(10)], run.branch.as_deref().unwrap_or("detached"))).await?;
        let repo_handle = self.registry.get(&run.repo)?;
        let (repo_name, sha, ws) = (run.repo.clone(), run.sha.clone(), workspace.clone());
        let checkout_cache = ci.checkout_cache.clone();
        let checkout_fut = async move {
            match checkout_cache {
                Some(cache) => cache.materialize_to(&repo_handle, &repo_name, &sha, &ws).await,
                None => {
                    tokio::task::spawn_blocking(move || neutrino_git::forge::checkout_into(&neutrino_git::local(&repo_handle), &sha, &ws)).await??;
                    Ok(false)
                }
            }
        };

        let started_services: Arc<Mutex<Vec<(usize, String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let services_fut = {
            let service_futs = def.services.iter().enumerate().map(|(idx, svc)| {
                let runner = &runner;
                let cx = &cx;
                let job_name = &name;
                let started_services = Arc::clone(&started_services);
                async move {
                    let sb = runner::ServiceBox {
                        name: format!("{job_name}-{}", svc.name),
                        image: svc.image.clone(),
                        env: svc.env.iter().map(|(k, v)| (k.clone(), expr::interpolate(v, cx).unwrap_or_else(|_| v.clone()))).collect(),
                        cpus: svc.cpus,
                        memory_mib: svc.memory_mib,
                    };
                    match runner.start_service(&sb).await {
                        Ok((id, host)) => {
                            started_services.lock().unwrap().push((idx, svc.name.clone(), id, host));
                            Ok::<_, (String, anyhow::Error)>(())
                        }
                        Err(e) => Err((svc.name.clone(), e)),
                    }
                }
            });
            try_join_all(service_futs)
        };
        for svc in &def.services {
            log.note(&format!("starting service {} ({})", svc.name, svc.image)).await?;
        }

        let (checkout_res, services_res) = tokio::join!(checkout_fut, services_fut);
        let mut started_list = std::mem::take(&mut *started_services.lock().unwrap());
        started_list.sort_by_key(|(idx, ..)| *idx);
        let services: Vec<String> = started_list.iter().map(|(_, _, id, _)| id.clone()).collect();
        let service_env: Vec<(String, String)> = started_list
            .iter()
            .map(|(_, svc_name, _, host)| (format!("{}_HOST", svc_name.to_ascii_uppercase()), host.clone()))
            .collect();

        let stop_services = |ids: Vec<String>| {
            let runner = runner.clone();
            async move {
                join_all(ids.into_iter().map(|id| {
                    let r = runner.clone();
                    async move {
                        r.stop(&id).await;
                        r.remove(&id).await;
                    }
                }))
                .await;
            }
        };

        if let Err((bad_svc, e)) = services_res {
            log.note(&format!("couldn't start service {bad_svc}: {e:#}")).await?;
            stop_services(services).await;
            store.finish_job(q.id, RunState::Failure, Some(&format!("service {bad_svc} didn't start")))?;
            rm_scratch(scratch).await;
            return Ok(());
        }
        if let Err(e) = checkout_res {
            log.note(&format!("checkout failed: {e}")).await?;
            stop_services(services).await;
            store.finish_job(q.id, RunState::Failure, Some("checkout failed"))?;
            rm_scratch(scratch).await;
            return Ok(());
        }
        if let Some(a) = ci.active.lock().unwrap().get_mut(&q.id) {
            a.services = services.clone();
        }

        // Resolve cache entries now that checkout exists, then restore disjoint caches in parallel
        // (overlapped with Graviton container startup when warm-cache paths don't overlap cache paths).
        let mut pending_restores: Vec<(usize, String, Vec<String>, workspace::Restored, Option<PathBuf>)> = Vec::new();
        let mut seen_cache_roots: Vec<String> = Vec::new();
        let mut caches_disjoint = true;
        for (idx, c) in def.cache.iter().enumerate() {
            let key = match expr::interpolate(&c.key, &cx) {
                Ok(k) if !k.trim().is_empty() => k,
                Ok(_) => {
                    log.note("a cache key came out empty; skipping that cache").await?;
                    continue;
                }
                Err(e) => {
                    log.note(&format!("cache key: {e}")).await?;
                    continue;
                }
            };
            let mut found = if store.use_cache(&run.repo, &key)? { Some((key.clone(), workspace::Restored::Hit)) } else { None };
            if found.is_none() {
                for prefix in &c.restore_keys {
                    let prefix = expr::interpolate(prefix, &cx).unwrap_or_else(|_| prefix.clone());
                    if let Some(k) = store.cache_with_prefix(&run.repo, &prefix)? {
                        store.use_cache(&run.repo, &k)?;
                        found = Some((k.clone(), workspace::Restored::From(k)));
                        break;
                    }
                }
            }
            for p in &c.paths {
                let norm = p.trim_end_matches('/').to_string();
                if seen_cache_roots.iter().any(|other| other == &norm || other.starts_with(&format!("{norm}/")) || norm.starts_with(&format!("{other}/"))) {
                    caches_disjoint = false;
                }
                seen_cache_roots.push(norm);
            }
            let dir = found.as_ref().map(|(from, _)| workspace::cache_dir(&self.state_dir, &run.repo, from));
            let outcome = found.map(|(_, o)| o).unwrap_or(workspace::Restored::Miss);
            pending_restores.push((idx, key, c.paths.clone(), outcome, dir));
        }

        let image = def.image.clone().map(|i| expr::interpolate(&i, &base_cx).unwrap_or(i)).unwrap_or_default();
        let warm_key = if def.runs_on == Executor::Graviton && remote_lease.is_none() {
            def.warm_cache.as_ref().map(|wc| compute_warm_key(&image, &def.services, &wc.paths, &def.setup, &workspace))
        } else {
            None
        };
        let overlap_container_and_cache = def.runs_on == Executor::Graviton && remote_lease.is_none() && {
            let warm_paths = def.warm_cache.as_ref().map(|w| w.paths.as_slice()).unwrap_or(&[]);
            !warm_paths.iter().any(|wp| seen_cache_roots.iter().any(|cp| cp == wp || cp.starts_with(&format!("{wp}/")) || wp.starts_with(&format!("{cp}/"))))
        };
        if def.runs_on == Executor::Host {
            log.note("running on this Mac, unisolated").await?;
        } else {
            log.note(&format!("starting {image} with {} CPUs and {} MiB on {}", def.cpus, def.memory_mib, runner.name())).await?;
        }
        let cache_disk_cfg = if def.runs_on == Executor::Graviton && def.cache_disk != CacheDisk::Disabled && remote_lease.is_none() {
            Some(cache_disk_paths(&self.state_dir, &run.repo, &q.job_id, run.pull))
        } else {
            None
        };
        let spec = runner::JobBox {
            name: name.clone(),
            image: image.clone(),
            cpus: def.cpus,
            memory_mib: def.memory_mib,
            workspace: workspace.clone(),
            cache_disk: cache_disk_cfg.as_ref().map(|(src, _)| src.clone()),
            cache_mount: cache_disk_cfg.as_ref().map(|_| "/cache".to_string()),
            saveable: warm_key.is_some(),
        };

        let restore_all_caches = || async {
            let mut results = Vec::with_capacity(pending_restores.len());
            if caches_disjoint && pending_restores.len() > 1 {
                let tasks = pending_restores.iter().map(|(idx, key, paths, outcome, dir)| {
                    let ws = workspace.clone();
                    let paths = paths.clone();
                    let key = key.clone();
                    let outcome = outcome.clone();
                    let dir = dir.clone();
                    let idx = *idx;
                    async move {
                        let final_outcome = match dir {
                            Some(dir) => match tokio::task::spawn_blocking(move || workspace::restore(&dir, &paths, &ws)).await? {
                                Ok(()) => outcome,
                                Err(e) => {
                                    return Ok::<_, anyhow::Error>((idx, key, workspace::Restored::Miss, Some(format!("couldn't restore cache: {e:#}"))));
                                }
                            },
                            None => workspace::Restored::Miss,
                        };
                        Ok((idx, key, final_outcome, None))
                    }
                });
                results = try_join_all(tasks).await?;
                results.sort_by_key(|(idx, ..)| *idx);
            } else {
                for (idx, key, paths, outcome, dir) in &pending_restores {
                    let (final_outcome, err_note) = match dir {
                        Some(dir) => {
                            let (d, p, ws) = (dir.clone(), paths.clone(), workspace.clone());
                            match tokio::task::spawn_blocking(move || workspace::restore(&d, &p, &ws)).await? {
                                Ok(()) => (outcome.clone(), None),
                                Err(e) => (workspace::Restored::Miss, Some(format!("couldn't restore cache: {e:#}"))),
                            }
                        }
                        None => (workspace::Restored::Miss, None),
                    };
                    results.push((*idx, key.clone(), final_outcome, err_note));
                }
            }
            Ok::<_, anyhow::Error>(results)
        };

        let mut start_cancelled = cancelled.clone();
        let start_container_fut = async {
            let mut hit = false;
            let res = if let Some(ref wkey) = warm_key {
                match runner.start_from_warm_template(wkey, &spec).await {
                    Ok(c) => {
                        hit = true;
                        Ok(c)
                    }
                    Err(_) => tokio::select! {
                        started = runner.start(&spec) => started,
                        _ = start_cancelled.changed() => Err(anyhow::anyhow!("cancelled")),
                    },
                }
            } else {
                tokio::select! {
                    started = runner.start(&spec) => started,
                    _ = start_cancelled.changed() => Err(anyhow::anyhow!("cancelled")),
                }
            };
            (hit, res)
        };

        let remote_ws_name = format!("ntr-r{}-j{}-a{}", run.id, q.id, q.attempt);
        let (cache_restore_res, (warm_hit, container)) = if let Some(ref lease) = remote_lease {
            let r = restore_all_caches().await;
            let c = match lease.worker.upload_workspace(&remote_ws_name, &workspace).await {
                Ok(remote_path) => {
                    let remote_spec = runner::JobBox { workspace: PathBuf::from(remote_path), ..spec.clone() };
                    tokio::select! {
                        started = runner.start(&remote_spec) => started,
                        _ = cancelled.changed() => Err(anyhow::anyhow!("cancelled")),
                    }
                }
                Err(e) => Err(e),
            };
            (r, (false, c))
        } else if overlap_container_and_cache {
            tokio::join!(restore_all_caches(), start_container_fut)
        } else {
            let r = restore_all_caches().await;
            let c = start_container_fut.await;
            (r, c)
        };

        let mut caches: Vec<(String, Vec<String>, workspace::Restored)> = Vec::new();
        for ((_, key, paths, _, _), (_, _, outcome, err_note)) in pending_restores.into_iter().zip(cache_restore_res?) {
            if let Some(note) = err_note {
                log.note(&note).await?;
            } else {
                match &outcome {
                    workspace::Restored::Hit => log.note(&format!("cache {key} restored")).await?,
                    workspace::Restored::From(k) => log.note(&format!("cache {key} not found; restored {k}")).await?,
                    workspace::Restored::Miss => log.note(&format!("cache {key} not found")).await?,
                }
            }
            caches.push((key, paths, outcome));
        }
        if warm_hit && let Some(ref wkey) = warm_key {
            log.note(&format!("started from warm VM template {wkey} (skipping setup)")).await?;
        }
        let container = match container {
            Ok(c) => c,
            Err(e) => {
                let cancel = *cancelled.borrow();
                log.note(&if cancel { "cancelled before the container started".to_string() } else { format!("couldn't start the container: {e:#}") }).await?;
                store.finish_job(q.id, if cancel { RunState::Cancelled } else { RunState::Failure }, if cancel { None } else { Some("couldn't start the container") })?;
                // It may have started after all; the reaper catches it otherwise.
                let mut stop_ids = vec![name.clone()];
                stop_ids.extend(services);
                stop_services(stop_ids).await;
                if let Some(ref lease) = remote_lease {
                    let _ = lease.worker.remove_workspace(&remote_ws_name).await;
                }
                rm_scratch(scratch).await;
                return Ok(());
            }
        };
        let active_container_id = if let Some(ref lease) = remote_lease {
            let qid = pool::format_remote_container_id(lease.worker.name(), &container);
            let _ = store.set_container(q.id, &qid);
            qid
        } else {
            container.clone()
        };
        if let Some(a) = ci.active.lock().unwrap().get_mut(&q.id) {
            a.container = Some(active_container_id.clone());
        }
        let exec_session = runner.open_exec_session();

        // The environment every step starts with.
        let mut env: Vec<(String, String)> = vec![
            ("CI".into(), "true".into()),
            ("NEUTRINO".into(), "true".into()),
            ("NEUTRINO_EVENT".into(), run.event.clone()),
            ("NEUTRINO_SHA".into(), run.sha.clone()),
            ("NEUTRINO_REPOSITORY".into(), run.repo.clone()),
            ("NEUTRINO_RUN_NUMBER".into(), run.number.to_string()),
            ("NEUTRINO_JOB".into(), q.job_id.clone()),
            ("NEUTRINO_WORKSPACE".into(), runner::WORKSPACE.into()),
        ];
        if let Some(b) = &run.branch {
            env.push(("NEUTRINO_BRANCH".into(), b.clone()));
        }
        if let Some(n) = run.pull {
            env.push(("NEUTRINO_PULL_REQUEST".into(), n.to_string()));
        }
        env.extend(service_env.iter().cloned());
        let build_cache_addr = self.build_cache.ensure_started().await.ok();
        let build_cache_token = build_cache_addr.map(|_| self.build_cache.mint_token(&run.repo, run.pull.is_none()));
        let build_cache_host = if let Some(ref lease) = remote_lease {
            lease.worker.coordinator_ip_for().unwrap_or_else(|| "127.0.0.1".into())
        } else if matches!(runner, Runner::Graviton(_)) {
            build_cache::GRAVITON_HOST_GATEWAY.to_string()
        } else {
            "127.0.0.1".to_string()
        };
        let mut env_cx = Map::new();
        for (k, v) in cx.values.get("env").and_then(|v| v.as_object()).cloned().unwrap_or_default() {
            env_cx.insert(k, v);
        }
        for (k, v) in &def.env {
            let value = expr::interpolate(v, &cx.clone().with("env", env_list(&env_cx))).unwrap_or_else(|_| v.clone());
            env_cx.insert(k.clone(), json!(value));
        }
        if cache_disk_cfg.is_some() {
            inject_default_cache_env(&mut env_cx);
        }
        if let (Some(addr), Some(tok)) = (build_cache_addr, build_cache_token.as_deref()) {
            build_cache::inject_build_cache_env(&mut env_cx, &build_cache_host, addr.port(), &run.repo, tok);
        }
        for (k, v) in &env_cx {
            env.push((k.clone(), expr::to_text(v)));
        }
        cx = cx.with("env", Value::Object(env_cx.clone()));

        let minute = ci.options.minute;
        let job_deadline = Instant::now() + minute * def.timeout_minutes;
        let idle = def.idle_minutes.map(|m| minute * m);
        let retention_days = def.snapshot_retention_days.unwrap_or(ci.options.snapshot_retention_days).clamp(1, 90);
        let (mut failed, mut stopped, mut was_cancelled) = (false, false, false);
        let mut job_error: Option<String> = None;
        let mut snapshot_info: Option<(String, Option<i32>)> = None;
        let mut already_frozen = false;

        // Pre-warmed setup phase (runs ONLY with secret-free base_cx before secrets enter).
        if !warm_hit && !def.setup.is_empty() {
            let mut setup_env: Vec<(String, String)> = vec![
                ("CI".into(), "true".into()),
                ("NEUTRINO".into(), "true".into()),
                ("NEUTRINO_EVENT".into(), run.event.clone()),
                ("NEUTRINO_SHA".into(), run.sha.clone()),
                ("NEUTRINO_REPOSITORY".into(), run.repo.clone()),
                ("NEUTRINO_RUN_NUMBER".into(), run.number.to_string()),
                ("NEUTRINO_JOB".into(), q.job_id.clone()),
                ("NEUTRINO_WORKSPACE".into(), runner::WORKSPACE.into()),
            ];
            if let Some(b) = &run.branch {
                setup_env.push(("NEUTRINO_BRANCH".into(), b.clone()));
            }
            if let Some(n) = run.pull {
                setup_env.push(("NEUTRINO_PULL_REQUEST".into(), n.to_string()));
            }
            setup_env.extend(service_env.iter().cloned());
            let mut base_env_cx = base_cx.values.get("env").and_then(|v| v.as_object()).cloned().unwrap_or_default();
            for (k, v) in &def.env {
                if !v.contains("secrets.") {
                    let value = expr::interpolate(v, &base_cx.clone().with("env", env_list(&base_env_cx))).unwrap_or_else(|_| v.clone());
                    base_env_cx.insert(k.clone(), json!(value));
                }
            }
            if cache_disk_cfg.is_some() {
                inject_default_cache_env(&mut base_env_cx);
            }
            for (k, v) in &base_env_cx {
                setup_env.push((k.clone(), expr::to_text(v)));
            }
            base_cx = base_cx.with("env", Value::Object(base_env_cx));

            for step in &def.setup {
                if stopped {
                    break;
                }
                base_cx.status = Status { failed, cancelled: false };
                let runs = match &step.condition {
                    Some(c) => c.holds(&base_cx).unwrap_or(false),
                    None => !failed,
                };
                if !runs {
                    continue;
                }
                let setup_label = step.name.clone().unwrap_or_else(|| step.label());
                log.note(&format!("setup: {setup_label}")).await?;
                let script = match expr::interpolate(&step.run, &base_cx) {
                    Ok(s) => s,
                    Err(e) => {
                        log.note(&format!("setup step run: bad expression: {e}")).await?;
                        failed = true;
                        stopped = true;
                        job_error = Some(format!("setup `{setup_label}` failed"));
                        break;
                    }
                };
                let mut step_env = setup_env.clone();
                for (k, v) in &step.env {
                    step_env.push((k.clone(), expr::interpolate(v, &base_cx).unwrap_or_else(|_| v.clone())));
                }
                let dir = step.working_directory.clone().unwrap_or_default();
                let deadline = match step.timeout_minutes {
                    Some(m) => job_deadline.min(Instant::now() + minute * m),
                    None => job_deadline,
                };
                let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
                let sess = exec_session.clone();
                let c = container.clone();
                let exec = tokio::spawn(async move { sess.exec(&c, &dir, &script, &step_env, tx).await });
                let mut why_stopped: Option<String> = None;
                loop {
                    tokio::select! {
                        chunk = rx.recv() => match chunk {
                            Some(bytes) => log.write(&bytes).await?,
                            None => break,
                        },
                        _ = tokio::time::sleep_until(deadline), if why_stopped.is_none() => {
                            why_stopped = Some("setup step timed out".into());
                            runner.stop(&container).await;
                            exec_session.reset().await;
                        }
                        _ = cancelled.changed(), if why_stopped.is_none() => {
                            if *cancelled.borrow() {
                                why_stopped = Some("cancelled".into());
                                was_cancelled = true;
                                runner.stop(&container).await;
                                exec_session.reset().await;
                            }
                        }
                    }
                }
                let res = exec.await?;
                log.flush().await?;
                if let Some(why) = why_stopped {
                    log.note(&why).await?;
                    stopped = true;
                    failed = true;
                    if !was_cancelled {
                        job_error = Some(why);
                    }
                } else if !matches!(res, Ok(0)) {
                    failed |= !step.continue_on_error;
                    if !step.continue_on_error {
                        stopped = true;
                        job_error = Some(format!("setup `{setup_label}` failed"));
                    }
                }
            }
        }

        if !warm_hit && !failed && !was_cancelled && let Some(ref wkey) = warm_key {
            match runner.save_warm_template(wkey, &container).await {
                Ok(()) => log.note(&format!("saved warm VM template {wkey}")).await?,
                Err(e) => log.note(&format!("couldn't save warm VM template {wkey}: {e:#}")).await?,
            }
        }

        for (i, step) in def.steps.iter().enumerate() {
            let i = i as u32;
            if stopped {
                break;
            }
            cx.status = Status { failed, cancelled: false };
            let runs = match &step.condition {
                Some(c) => c.holds(&cx).unwrap_or(false),
                None => !failed,
            };
            if !runs {
                store.finish_step(q.id, i, RunState::Skipped, None, log.offset)?;
                continue;
            }
            store.start_step(q.id, i, log.offset)?;
            self.runs_changed(&run.repo);
            let script = match expr::interpolate(&step.run, &cx) {
                Ok(s) => s,
                Err(e) => {
                    log.note(&format!("this step's run: has a bad expression: {e}")).await?;
                    store.finish_step(q.id, i, RunState::Failure, None, log.offset)?;
                    failed |= !step.continue_on_error;
                    continue;
                }
            };
            let mut step_env = env.clone();
            for (k, v) in &step.env {
                step_env.push((k.clone(), expr::interpolate(v, &cx).unwrap_or_else(|_| v.clone())));
            }
            let dir = step.working_directory.clone().unwrap_or_default();
            let deadline = match step.timeout_minutes {
                Some(m) => job_deadline.min(Instant::now() + minute * m),
                None => job_deadline,
            };
            let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
            let sess = exec_session.clone();
            let c = container.clone();
            let exec = tokio::spawn(async move { sess.exec(&c, &dir, &script, &step_env, tx).await });

            let mut last_output = Instant::now();
            let mut why_stopped: Option<String> = None;
            let mut since_flush = Instant::now();
            let step_label = step.name.clone().unwrap_or_else(|| step.label());
            loop {
                let idle_at = idle.map(|d| last_output + d);
                tokio::select! {
                    chunk = rx.recv() => match chunk {
                        Some(bytes) => {
                            log.write(&bytes).await?;
                            last_output = Instant::now();
                            if since_flush.elapsed() > Duration::from_millis(1000) {
                                store.step_log_end(q.id, i, log.offset)?;
                                since_flush = Instant::now();
                            }
                        }
                        None => break,
                    },
                    _ = tokio::time::sleep_until(deadline), if why_stopped.is_none() => {
                        why_stopped = Some(if deadline == job_deadline {
                            format!("the job ran past its {}-minute timeout", def.timeout_minutes)
                        } else {
                            format!("the step ran past its {}-minute timeout", step.timeout_minutes.unwrap_or(0))
                        });
                        if !already_frozen && (def.timeout_snapshot || step.snapshot_on_fail.unwrap_or(def.snapshot_on_fail)) {
                            snapshot_info = Some((step_label.clone(), None));
                            already_frozen = self.capture_frozen_snapshot(&runner, &store, run.id, q.id, &container, snapshot_info.as_ref(), retention_days, &mut log).await;
                        }
                        runner.stop(&container).await;
                        exec_session.reset().await;
                    }
                    _ = tokio::time::sleep_until(idle_at.unwrap_or(deadline)), if idle_at.is_some() && why_stopped.is_none() => {
                        why_stopped = Some(format!("the step printed nothing for {} minutes", def.idle_minutes.unwrap_or(0)));
                        if !already_frozen && (def.timeout_snapshot || step.snapshot_on_fail.unwrap_or(def.snapshot_on_fail)) {
                            snapshot_info = Some((step_label.clone(), None));
                            already_frozen = self.capture_frozen_snapshot(&runner, &store, run.id, q.id, &container, snapshot_info.as_ref(), retention_days, &mut log).await;
                        }
                        runner.stop(&container).await;
                        exec_session.reset().await;
                    }
                    _ = cancelled.changed(), if why_stopped.is_none() => {
                        if *cancelled.borrow() {
                            why_stopped = Some("cancelled".into());
                            was_cancelled = true;
                            runner.stop(&container).await;
                            exec_session.reset().await;
                        }
                    }
                }
            }
            let result = exec.await?;
            log.flush().await?;
            let state = if let Some(why) = &why_stopped {
                stopped = true;
                log.note(why).await?;
                if was_cancelled {
                    RunState::Cancelled
                } else {
                    job_error = Some(why.clone());
                    RunState::Failure
                }
            } else {
                match &result {
                    Ok(0) => RunState::Success,
                    Ok(code) => {
                        log.note(&format!("exited with {code}")).await?;
                        RunState::Failure
                    }
                    Err(e) => {
                        log.note(&format!("the runner failed: {e:#}")).await?;
                        stopped = true;
                        job_error = Some("runner lost".into());
                        RunState::Failure
                    }
                }
            };
            store.finish_step(q.id, i, state, result.as_ref().ok().copied(), log.offset)?;
            if state == RunState::Failure {
                if !step.continue_on_error {
                    failed = true;
                }
                if snapshot_info.is_none() && step.snapshot_on_fail.unwrap_or(def.snapshot_on_fail) {
                    snapshot_info = Some((step_label, result.as_ref().ok().copied()));
                }
            }
            self.runs_changed(&run.repo);
        }

        let state = if was_cancelled {
            RunState::Cancelled
        } else if failed && !def.continue_on_error {
            RunState::Failure
        } else {
            RunState::Success
        };

        if state == RunState::Failure && !was_cancelled && !already_frozen && snapshot_info.is_some() {
            self.capture_frozen_snapshot(&runner, &store, run.id, q.id, &container, snapshot_info.as_ref(), retention_days, &mut log).await;
        }

        // Artifacts, whatever the steps did (a failed build's logs are worth keeping); not after a cancel.
        let mut artifact_digests: Vec<Value> = Vec::new();
        if !def.artifacts.is_empty() && !was_cancelled {
            let dest = self.state_dir.join("artifacts").join(run.id.to_string()).join(&q.key);
            let collected = if let Some(ref lease) = remote_lease {
                collect_remote_artifacts(&exec_session, &container, &lease.worker, &remote_ws_name, &def.artifacts, &dest).await
            } else {
                let (ws, patterns, d) = (workspace.clone(), def.artifacts.clone(), dest.clone());
                tokio::task::spawn_blocking(move || workspace::collect_with_digests(&ws, &patterns, &d)).await?
            };
            match collected {
                Ok(kept) if kept.is_empty() => log.note("no files matched the artifacts").await?,
                Ok(kept) => {
                    let total: u64 = kept.iter().map(|(_, n, _)| n).sum();
                    for (path, size, digest) in &kept {
                        store.add_artifact(run.id, &q.key, path, *size)?;
                        artifact_digests.push(json!({ "path": path, "size": size, "sha256": digest }));
                    }
                    log.note(&format!("kept {} artifact file{} ({} KB)", kept.len(), if kept.len() == 1 { "" } else { "s" }, total.div_ceil(1024))).await?;
                }
                Err(e) => log.note(&format!("couldn't keep the artifacts: {e:#}")).await?,
            }
        }
        // Caches are saved after a job that passed, unless they were an exact hit.
        if state == RunState::Success {
            for (key, paths, outcome) in &caches {
                if *outcome == workspace::Restored::Hit {
                    continue;
                }
                let dir = workspace::cache_dir(&self.state_dir, &run.repo, key);
                let (p, ws) = (paths.clone(), workspace.clone());
                match tokio::task::spawn_blocking(move || workspace::save(&dir, &p, &ws)).await? {
                    Ok(size) => {
                        store.save_cache(&run.repo, key, size)?;
                        log.note(&format!("saved cache {key} ({} KB)", size.div_ceil(1024))).await?;
                    }
                    Err(e) => log.note(&format!("couldn't save cache {key}: {e:#}")).await?,
                }
            }
            if let Some((_, ref save_dest)) = cache_disk_cfg {
                match runner.save_cache_disk(&container, save_dest).await {
                    Ok(size) if size > 0 => {
                        log.note(&format!("saved /cache ext4 disk ({} KB)", size.div_ceil(1024))).await?;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        log.note(&format!("couldn't save /cache ext4 disk: {e:#}")).await?;
                    }
                }
            }
        }

        // SLSA L3 provenance attestation + automatic JIT deploy credential cleanup.
        if !was_cancelled {
            let mut wf_hash = Sha256::new();
            wf_hash.update(run.workflow.as_bytes());
            wf_hash.update(image.as_bytes());
            let wf_digest: String = wf_hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
            match self.record_provenance(
                &run.repo,
                &run.sha,
                ProvenanceKind::Ci,
                json!({
                    "run_id": run.id,
                    "run_number": run.number,
                    "job_id": q.id,
                    "job_key": q.key,
                    "workflow": run.workflow,
                    "workflow_digest": wf_digest,
                    "input_digest": input_digest,
                    "image": image,
                    "executor": def.runs_on.name(),
                    "state": state.name(),
                    "artifacts": artifact_digests,
                }),
                None,
            ) {
                Ok(rec) => {
                    if state == RunState::Success
                        && let Some(ref d) = input_digest
                    {
                        let _ = store.set_provenance_input_digest(rec.id, d);
                    }
                }
                Err(e) => {
                    let _ = log.note(&format!("couldn't record CI provenance: {e:#}")).await;
                }
            }
        }
        if let Some(ref env_name) = q.environment {
            let _ = store.purge_jit_secrets_for(&run.repo, env_name);
        }
        if let Some(tok) = build_cache_token.as_deref() {
            self.build_cache.revoke_token(tok);
        }

        // Stop containers in parallel, move scratch outside `runs/<run>/` in O(1),
        // release the CI budget + unblock dependent jobs immediately, and offload
        // container removal, recursive cleanup, and fast gzip log compression.
        let mut all_containers = vec![container.clone()];
        all_containers.extend(services.iter().cloned());
        join_all(all_containers.iter().map(|id| runner.stop(id))).await;

        {
            let mut reaping = ci.reaping_containers.lock().unwrap();
            reaping.insert(active_container_id.clone());
            for id in &services {
                reaping.insert(id.clone());
            }
        }

        let teardown_root = self.state_dir.join("teardown");
        let _ = std::fs::create_dir_all(&teardown_root);
        let moved_scratch = teardown_root.join(format!("r{}-j{}-a{}", run.id, q.id, q.attempt));
        let _ = std::fs::remove_dir_all(&moved_scratch);
        let bg_scratch = if scratch.exists() && std::fs::rename(&scratch, &moved_scratch).is_ok() {
            moved_scratch
        } else {
            scratch
        };

        log.note(&format!("job {}", state.name())).await?;
        drop(log);
        drop(exec_session);
        store.finish_job(q.id, state, job_error.as_deref())?;
        ci.active.lock().unwrap().remove(&q.id);
        self.settled(run.id, &run.repo);
        ci.wake.notify_one();

        let teardown_sem = Arc::clone(&ci.teardown_sem);
        let reaping_set = Arc::clone(&ci.reaping_containers);
        let lp = log_path.clone();
        let bg_runner = runner.clone();
        tokio::spawn(async move {
            let _permit = teardown_sem.acquire_owned().await;
            let _lease = remote_lease;
            join_all(all_containers.iter().map(|id| bg_runner.remove(id))).await;
            if let Some(ref lease) = _lease {
                let _ = lease.worker.remove_workspace(&remote_ws_name).await;
            }
            {
                let mut reaping = reaping_set.lock().unwrap();
                reaping.remove(&active_container_id);
                for id in &services {
                    reaping.remove(id);
                }
            }
            let _ = tokio::task::spawn_blocking(move || {
                let _ = workspace::remove_tree(&bg_scratch);
                let _ = workspace::compress_log(&lp);
            })
            .await;
        });
        Ok(())
    }

    fn snapshots_dir(&self) -> PathBuf {
        self.state_dir.join("ci-snapshots")
    }

    #[allow(clippy::too_many_arguments)]
    async fn capture_frozen_snapshot(
        &self,
        runner: &Runner,
        store: &neutrino_store::Store,
        run_id: i64,
        job_id: i64,
        container: &str,
        info: Option<&(String, Option<i32>)>,
        retention_days: u32,
        log: &mut Log,
    ) -> bool {
        let Some((step_name, exit_code)) = info else { return false };
        let bundle_dir = self.snapshots_dir().join(format!("run-{run_id}-job-{job_id}"));
        match runner.freeze_and_export(container, &bundle_dir, *exit_code, Some(step_name.as_str())).await {
            Ok(exported) => {
                let expires_at = now() + i64::from(retention_days) * 86_400;
                let path_str = bundle_dir.to_string_lossy().into_owned();
                if let Err(e) = store.set_job_frozen_snapshot(job_id, &path_str, exported.size_bytes, Some(step_name), *exit_code, expires_at) {
                    let _ = log.note(&format!("froze VM but couldn't record snapshot metadata: {e:#}")).await;
                    return false;
                }
                let _ = log
                    .note(&format!(
                        "froze failed VM snapshot ({} KB, vm_state={}) at {} (kept {retention_days}d)",
                        exported.size_bytes.div_ceil(1024),
                        exported.has_vm_state,
                        bundle_dir.display()
                    ))
                    .await;
                true
            }
            Err(e) => {
                let _ = log.note(&format!("couldn't freeze failed VM snapshot: {e:#}")).await;
                false
            }
        }
    }

    pub(crate) async fn attach_frozen_job(&self, repo: &str, job_id: i64) -> Result<neutrino_proto::Response> {
        let ci = self.ci()?;
        let store = self.store()?;
        let job = store.job(job_id)?;
        let run = store.run(job.run)?;
        if run.repo != repo {
            bail!("job {job_id} isn't in {repo}");
        }
        let Some(raw_path) = job.frozen_snapshot_path.clone() else {
            bail!("job {} has no frozen VM snapshot", job.key);
        };
        let snap_root = self.snapshots_dir();
        std::fs::create_dir_all(&snap_root)?;
        let root_canon = snap_root.canonicalize().context("resolving snapshots directory")?;
        let bundle_canon = Path::new(&raw_path)
            .canonicalize()
            .with_context(|| format!("frozen snapshot is gone from disk ({raw_path})"))?;
        if !bundle_canon.starts_with(&root_canon) {
            bail!("refusing frozen snapshot outside ci-snapshots");
        }
        let debug_name = format!("ntr-dbg-r{}-j{}-{}", run.number, job.id, now() % 10000);
        let restored = ci.options.runner.restore_frozen(&bundle_canon, &debug_name, true).await?;
        let container_id = restored.id.clone();
        let container_name = restored.name.clone();
        Ok(neutrino_proto::Response::FrozenAttached(FrozenAttachment {
            job: job_id,
            container_id: container_id.clone(),
            container_name: container_name.clone(),
            workdir: restored.workdir,
            failed_step: job.frozen_failed_step,
            exit_code: job.frozen_exit_code,
            cli_command: format!("grav exec -it {container_name} sh"),
            deep_link: format!("graviton://container/{container_id}/terminal"),
        }))
    }
}

/// Deterministic SHA-256 template key for a secret-free pre-warmed CI VM (`warm-cache:`).
fn compute_warm_key(image: &str, services: &[Service], paths: &[String], setup: &[Step], workspace: &Path) -> String {
    let mut h = Sha256::new();
    h.update(b"neutrino-warm-v1\n");
    h.update(image.as_bytes());
    h.update(b"\n");

    let mut svcs: Vec<(&str, &str)> = services.iter().map(|s| (s.name.as_str(), s.image.as_str())).collect();
    svcs.sort_unstable();
    for (name, img) in svcs {
        h.update(b"svc:");
        h.update(name.as_bytes());
        h.update(b"=");
        h.update(img.as_bytes());
        h.update(b"\n");
    }

    let mut sorted_paths: Vec<&str> = paths.iter().map(|s| s.as_str()).collect();
    sorted_paths.sort_unstable();
    for rel in sorted_paths {
        h.update(b"file:");
        h.update(rel.as_bytes());
        h.update(b":");
        let full = workspace.join(rel);
        if let Ok(bytes) = std::fs::read(&full) {
            h.update((bytes.len() as u64).to_le_bytes());
            h.update(&bytes);
        } else {
            h.update(b"<missing>");
        }
        h.update(b"\n");
    }

    for step in setup {
        h.update(b"setup:");
        h.update(step.shell.as_deref().unwrap_or("sh").as_bytes());
        h.update(b":");
        h.update(step.working_directory.as_deref().unwrap_or("").as_bytes());
        h.update(b":");
        h.update(step.run.as_bytes());
        h.update(b"\n");
        for (k, v) in &step.env {
            h.update(k.as_bytes());
            h.update(b"=");
            h.update(v.as_bytes());
            h.update(b"\n");
        }
    }

    let digest = h.finalize();
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("ntr-warm-{hex}")
}

/// A job's log file, appended to.
pub(crate) struct Log {
    file: tokio::fs::File,
    pub(crate) offset: u64,
    at_line_start: bool,
    /// Replaces secrets in everything written.
    masker: Option<neutrino_vault::Masker>,
}

impl Log {
    pub(crate) async fn open(path: &Path) -> Result<Log> {
        let file = tokio::fs::OpenOptions::new().create(true).append(true).open(path).await.with_context(|| format!("opening {}", path.display()))?;
        let offset = file.metadata().await?.len();
        Ok(Log { file, offset, at_line_start: true, masker: None })
    }

    /// Output from a step: masked, so part of it may be held back until the next write.
    pub(crate) async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let masked = match self.masker.as_mut() {
            Some(m) => m.push(bytes),
            None => bytes.to_vec(),
        };
        self.raw(&masked).await
    }

    /// Whatever the masker held back.
    pub(crate) async fn flush(&mut self) -> Result<()> {
        if let Some(rest) = self.masker.as_mut().map(|m| m.flush()) {
            self.raw(&rest).await?;
        }
        Ok(())
    }

    async fn raw(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.file.write_all(bytes).await?;
        self.offset += bytes.len() as u64;
        self.at_line_start = bytes.ends_with(b"\n");
        Ok(())
    }

    /// A line from Neutrino itself, marked so the app can tell it apart.
    pub(crate) async fn note(&mut self, text: &str) -> Result<()> {
        self.flush().await?;
        let text = self.masker.as_ref().map(|m| m.mask(text)).unwrap_or_else(|| text.to_string());
        let lead = if self.at_line_start { "" } else { "\n" };
        self.raw(format!("{lead}\u{25b8} {text}\n").as_bytes()).await
    }
}

fn clean_cache_slug(s: &str) -> String {
    let out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() { "default".into() } else { trimmed.to_string() }
}

/// Path to the persistent `/dev/vdc` ext4 cache disk populated by Shadow CI runs.
pub(crate) fn shadow_cache_disk_path(state_dir: &Path, repo: &str) -> PathBuf {
    state_dir.join("cache-disks").join(clean_cache_slug(repo)).join("shadow.img")
}

/// Compute `(source_cache_disk, save_dest_cache_disk)` for `/dev/vdc` ext4 cache disks.
/// Trusted pushes read/write `trusted-<job>.img`; pull requests read from `pr-<num>-<job>.img`
/// (seeding from `trusted-<job>.img` if present) and write only to `pr-<num>-<job>.img`.
/// If neither exists yet, cold CI jobs seed from Shadow CI's `shadow.img` without writing back to it.
pub(crate) fn cache_disk_paths(state_dir: &Path, repo: &str, job_id: &str, pull: Option<u32>) -> (PathBuf, PathBuf) {
    let dir = state_dir.join("cache-disks").join(clean_cache_slug(repo));
    let job_slug = clean_cache_slug(job_id);
    let trusted = dir.join(format!("trusted-{job_slug}.img"));
    let shadow = dir.join("shadow.img");
    if let Some(pr) = pull {
        let pr_img = dir.join(format!("pr-{pr}-{job_slug}.img"));
        let src = if pr_img.is_file() {
            pr_img.clone()
        } else if trusted.is_file() {
            trusted
        } else if shadow.is_file() {
            shadow
        } else {
            pr_img.clone()
        };
        (src, pr_img)
    } else {
        let src = if !trusted.is_file() && shadow.is_file() { shadow } else { trusted.clone() };
        (src, trusted)
    }
}

pub(crate) fn inject_default_cache_env(env_cx: &mut Map<String, Value>) {
    for (k, v) in [
        ("CARGO_TARGET_DIR", "/cache/cargo-target"),
        ("CARGO_HOME", "/cache/cargo"),
        ("NPM_CONFIG_CACHE", "/cache/npm"),
        ("PNPM_STORE_DIR", "/cache/pnpm"),
        ("GOCACHE", "/cache/go-build"),
        ("GOMODCACHE", "/cache/go-mod"),
        ("PIP_CACHE_DIR", "/cache/pip"),
        ("UV_CACHE_DIR", "/cache/uv"),
    ] {
        env_cx.entry(k).or_insert_with(|| json!(v));
    }
}

fn write_note_sync(path: &Path, text: &str) {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "\u{25b8} {text}");
    }
}

fn job_has_secrets(def: &neutrino_ci::Job, wf: &Workflow) -> bool {
    let any_str = |s: &str| s.contains("secrets.");
    wf.env.values().any(|v| any_str(v))
        || def.env.values().any(|v| any_str(v))
        || def.steps.iter().any(|s| any_str(&s.run) || s.env.values().any(|v| any_str(v)))
        || def.setup.iter().any(|s| any_str(&s.run) || s.env.values().any(|v| any_str(v)))
        || def.services.iter().any(|svc| svc.env.values().any(|v| any_str(v)))
}

fn job_is_memoizable(def: &neutrino_ci::Job, wf: &Workflow, repo_memoize: bool) -> bool {
    let enabled = def.memoize.or(wf.memoize).unwrap_or(repo_memoize);
    enabled
        && def.environment.is_none()
        && def.artifacts.is_empty()
        && !def.continue_on_error
        && !job_has_secrets(def, wf)
}

impl Daemon {
    fn compute_job_input_digest(
        &self,
        run: &Run,
        q: &neutrino_store::QueuedJob,
        wf: &Workflow,
        def: &neutrino_ci::Job,
        image: &str,
    ) -> Option<String> {
        let entry = self.registry.get(&run.repo).ok()?;
        let gix_repo = neutrino_git::local(&entry);
        let oid = gix::ObjectId::from_hex(run.sha.as_bytes()).ok()?;
        let commit = gix_repo.find_commit(oid).ok()?;
        let tree_id = commit.tree_id().ok()?.to_string();

        let mut h = Sha256::new();
        h.update(b"neutrino-job-memo-v1\0");
        h.update(run.repo.as_bytes());
        h.update(b"\0");
        h.update(q.key.as_bytes());
        h.update(b"\0");
        h.update(def.runs_on.name().as_bytes());
        h.update(b"\0");
        h.update(image.as_bytes());
        h.update(b"\0");
        h.update(tree_id.as_bytes());
        h.update(b"\0");
        h.update(q.matrix.as_bytes());
        for (k, v) in &wf.env {
            h.update(b"\0we:");
            h.update(k.as_bytes());
            h.update(b"=");
            h.update(v.as_bytes());
        }
        for (k, v) in &def.env {
            h.update(b"\0je:");
            h.update(k.as_bytes());
            h.update(b"=");
            h.update(v.as_bytes());
        }
        for s in def.setup.iter().chain(def.steps.iter()) {
            h.update(b"\0st:");
            h.update(s.run.as_bytes());
            h.update(b"\0");
            h.update(s.shell.as_deref().unwrap_or("").as_bytes());
            h.update(b"\0");
            h.update(s.working_directory.as_deref().unwrap_or("").as_bytes());
            for (k, v) in &s.env {
                h.update(b"\0se:");
                h.update(k.as_bytes());
                h.update(b"=");
                h.update(v.as_bytes());
            }
        }
        Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }
}

async fn collect_remote_artifacts(
    exec_session: &runner::ExecSession,
    container: &str,
    worker: &pool::RemoteWorker,
    remote_ws_name: &str,
    patterns: &[String],
    dest: &Path,
) -> Result<Vec<(String, u64, String)>> {
    let (tx, mut rx) = mpsc::channel(64);
    let code = exec_session.exec(container, "", "find . -maxdepth 8 -type f", &[], tx).await?;
    let mut listing = Vec::new();
    while let Some(chunk) = rx.recv().await {
        listing.extend_from_slice(&chunk);
    }
    if code != 0 {
        bail!("listing remote artifacts exited with {code}");
    }
    let rels: Vec<String> = String::from_utf8_lossy(&listing)
        .lines()
        .map(str::trim)
        .filter_map(|l| l.strip_prefix("./").or(Some(l)))
        .filter(|rel| !rel.is_empty() && patterns.iter().any(|p| neutrino_ci::glob(p, rel)))
        .map(String::from)
        .collect();
    let mut kept = Vec::new();
    for rel in rels {
        workspace::validate_rel_path(&rel)?;
        let bytes = worker.download_artifact(remote_ws_name, &rel).await?;
        let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        let len = bytes.len() as u64;
        let out_path = dest.join(&rel);
        if let Some(parent) = out_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&out_path, &bytes).await?;
        kept.push((rel, len, digest));
    }
    Ok(kept)
}

async fn append_note(path: &Path, text: &str) {
    if let Ok(mut log) = Log::open(path).await {
        let _ = log.note(text).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_resources_default_are_sane() {
        let (cpus, mem) = detect_host_resources();
        assert!(cpus >= 4);
        assert!(mem >= 6 * 1024);
    }

    #[test]
    fn backfill_reserves_after_starvation_timeout() {
        let now = Instant::now();
        let mut blocked = HashMap::new();
        blocked.insert(10i64, now - Duration::from_secs(35));
        blocked.insert(11i64, now - Duration::from_secs(1));
        assert!(now.saturating_duration_since(blocked[&10]) >= BACKFILL_STARVE_TIMEOUT);
        assert!(now.saturating_duration_since(blocked[&11]) < BACKFILL_STARVE_TIMEOUT);
    }

    #[test]
    fn cache_disk_paths_and_env_defaults_isolate_prs_and_respect_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let (t_src, t_dst) = cache_disk_paths(tmp.path(), "app", "rust-build", None);
        assert_eq!(t_src, t_dst);
        assert!(t_dst.ends_with("cache-disks/app/trusted-rust-build.img"));

        // Without trusted or shadow img present, PR points at its own pr-42 img.
        let (p_src, p_dst) = cache_disk_paths(tmp.path(), "app", "rust-build", Some(42));
        assert!(p_src.ends_with("pr-42-rust-build.img"));
        assert!(p_dst.ends_with("pr-42-rust-build.img"));

        // When shadow.img exists and neither trusted nor pr exists, cold CI jobs seed from shadow.img.
        let shadow_img = shadow_cache_disk_path(tmp.path(), "app");
        std::fs::create_dir_all(shadow_img.parent().unwrap()).unwrap();
        std::fs::write(&shadow_img, b"shadow").unwrap();
        let (s_pr_src, s_pr_dst) = cache_disk_paths(tmp.path(), "app", "rust-build", Some(42));
        assert_eq!(s_pr_src, shadow_img);
        assert_eq!(s_pr_dst, p_dst);
        let (s_tr_src, s_tr_dst) = cache_disk_paths(tmp.path(), "app", "rust-build", None);
        assert_eq!(s_tr_src, shadow_img);
        assert_eq!(s_tr_dst, t_dst);

        // Once trusted img exists, PR seeds from trusted (higher priority than shadow) and saves ONLY to pr-42.
        std::fs::write(&t_dst, b"trusted").unwrap();
        let (p_src2, p_dst2) = cache_disk_paths(tmp.path(), "app", "rust-build", Some(42));
        assert_eq!(p_src2, t_dst);
        assert_eq!(p_dst2, p_dst);

        let mut env_cx = Map::new();
        env_cx.insert("CARGO_TARGET_DIR".into(), json!("/custom/target"));
        inject_default_cache_env(&mut env_cx);
        assert_eq!(env_cx["CARGO_TARGET_DIR"], json!("/custom/target"));
        assert_eq!(env_cx["CARGO_HOME"], json!("/cache/cargo"));
        assert_eq!(env_cx["GOCACHE"], json!("/cache/go-build"));
    }
}
