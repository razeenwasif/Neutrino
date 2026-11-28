//! What the server does on its own: scheduled workflows, pruning old logs,
//! artifacts and caches, and nightly snapshots of the database.

use std::path::PathBuf;

use anyhow::Result;
use neutrino_ci::cron::{Cron, Moment};
use neutrino_store::now;

use crate::Daemon;

impl Daemon {
    /// Start the scheduled workflows due at `at` (Unix seconds, read in UTC),
    /// on each hosted repo's default branch. Each line fires once per minute,
    /// even across restarts. Returns the runs started.
    #[doc(hidden)]
    pub fn fire_schedules(&self, at: i64) -> Vec<i64> {
        let (Ok(store), Some(ci)) = (self.store(), self.ci.as_ref()) else { return Vec::new() };
        let minute = at.div_euclid(60);
        let moment = Moment::utc(minute * 60);
        let mut started = Vec::new();
        for repo in self.registry.list().into_iter().filter(|r| r.bare && r.error.is_none()) {
            let Ok(handle) = self.registry.get(&repo.id) else { continue };
            let local = neutrino_git::local(&handle);
            let (Ok(Some(head)), Ok(sha)) = (local.head_name(), local.head_id()) else { continue };
            let branch = head.shorten().to_string();
            let sha = sha.to_string();
            let Ok(files) = self.workflows_at(&local, &sha) else { continue };
            let before = started.len();
            for (file, parsed) in files {
                let Ok(wf) = parsed else { continue };
                for line in &wf.on.schedule {
                    let Ok(cron) = Cron::parse(line) else { continue };
                    if !cron.matches(moment) || store.schedule_mark(&repo.id, &file, line).ok().flatten() == Some(minute) {
                        continue;
                    }
                    let _ = store.set_schedule_mark(&repo.id, &file, line, minute);
                    match self.create_run(&repo.id, &file, Ok(wf.clone()), "schedule", Some(&branch), &sha, None, None) {
                        Ok(id) => started.push(id),
                        Err(e) => eprintln!("can't start scheduled {file} in {}: {e:#}", repo.id),
                    }
                    // One run per workflow per minute, however many lines match.
                    break;
                }
            }
            if started.len() > before {
                self.runs_changed(&repo.id);
            }
        }
        if !started.is_empty() {
            ci.wake.notify_one();
        }
        started
    }

    /// Drop logs and artifacts of runs finished longer ago than the retention
    /// period, evict least recently used caches over the size cap, compress
    /// finished job logs, and checkpoint/optimize SQLite.
    pub(crate) fn prune(&self) -> Result<()> {
        let store = self.store()?;
        let ci = self.ci.as_ref().expect("server");
        let before = now() - i64::from(ci.options.retention_days) * 86_400;
        for run in store.finished_before(before)? {
            let _ = super::workspace::remove_tree(&self.runs_dir().join(run.to_string()));
            let artifacts = self.state_dir.join("artifacts").join(run.to_string());
            if artifacts.exists() {
                let _ = super::workspace::remove_tree(&artifacts);
                store.forget_artifacts(run)?;
            }
        }
        let caches = store.caches_by_use()?;
        let mut total: u64 = caches.iter().map(|(_, _, s)| s).sum();
        let cap = ci.options.cache_mib * 1024 * 1024;
        for (repo, key, size) in caches {
            if total <= cap {
                break;
            }
            let _ = super::workspace::remove_tree(&super::workspace::cache_dir(&self.state_dir, &repo, &key));
            store.drop_cache(&repo, &key)?;
            total = total.saturating_sub(size);
        }
        let now_ts = now();
        for (job_id, path) in store.expired_frozen_snapshots(now_ts)? {
            let _ = super::workspace::remove_tree(&PathBuf::from(&path));
            store.clear_job_frozen_snapshot(job_id)?;
        }
        let snaps = store.frozen_snapshots_oldest_first()?;
        let mut snap_total: u64 = snaps.iter().map(|(_, _, s)| s).sum();
        let snap_cap = ci.options.snapshot_quota_mib * 1024 * 1024;
        for (job_id, path, size) in snaps {
            if snap_total <= snap_cap {
                break;
            }
            let _ = super::workspace::remove_tree(&PathBuf::from(&path));
            store.clear_job_frozen_snapshot(job_id)?;
            snap_total = snap_total.saturating_sub(size);
        }
        if let Some(cache) = &ci.checkout_cache {
            let _ = cache.prune(2 * 1024 * 1024 * 1024, 20);
        }
        if let Some(nc) = &ci.nexus_cache {
            let _ = nc.prune(1024 * 1024 * 1024, 20);
        }
        let teardown_dir = self.state_dir.join("teardown");
        if let Ok(entries) = std::fs::read_dir(&teardown_dir) {
            let cutoff = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(3600)).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            for entry in entries.flatten() {
                if let Ok(m) = entry.metadata()
                    && m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH) < cutoff
                {
                    let _ = super::workspace::remove_tree(&entry.path());
                }
            }
        }
        let cache_disks_dir = self.state_dir.join("cache-disks");
        if let Ok(repos) = std::fs::read_dir(&cache_disks_dir) {
            let mut imgs: Vec<(PathBuf, std::time::SystemTime, u64)> = Vec::new();
            for repo_dir in repos.flatten() {
                if let Ok(files) = std::fs::read_dir(repo_dir.path()) {
                    for f in files.flatten() {
                        let p = f.path();
                        if p.extension().is_some_and(|e| e == "img")
                            && let Ok(m) = f.metadata()
                        {
                            #[cfg(unix)]
                            let bytes = {
                                use std::os::unix::fs::MetadataExt;
                                m.blocks().saturating_mul(512)
                            };
                            #[cfg(not(unix))]
                            let bytes = m.len();
                            imgs.push((p, m.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH), bytes));
                        }
                    }
                }
            }
            let mut img_total: u64 = imgs.iter().map(|i| i.2).sum();
            if img_total > cap {
                imgs.sort_by_key(|i| i.1);
                for (p, _, bytes) in imgs {
                    if img_total <= cap {
                        break;
                    }
                    if std::fs::remove_file(&p).is_ok() {
                        img_total = img_total.saturating_sub(bytes);
                    }
                }
            }
        }
        let _ = super::build_cache::prune_build_cache(
            self.build_cache.dir(),
            ci.options.build_cache_mib * 1024 * 1024,
        );
        self.compress_finished_logs();
        let _ = store.optimize();
        Ok(())
    }

    /// Compress any leftover plain `.log` files belonging to finished runs.
    pub(crate) fn compress_finished_logs(&self) {
        let Ok(store) = self.store() else { return };
        let Ok(runs) = std::fs::read_dir(self.runs_dir()) else { return };
        for run_dir in runs.flatten() {
            let Ok(id) = run_dir.file_name().to_string_lossy().parse::<i64>() else { continue };
            let finished = store.run(id).map(|r| r.state.finished()).unwrap_or(false);
            if !finished {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(run_dir.path()) else { continue };
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().is_some_and(|e| e == "log") {
                    let _ = super::workspace::compress_log(&p);
                }
            }
        }
    }

    /// Nightly repository maintenance: pack refs, repack with high compression
    /// (deep delta pass on first run), prune stale unreachable objects, rebuild
    /// commit-graphs, and evict cached gitoxide handles so unlinked pack space
    /// is reclaimed immediately.
    pub(crate) fn maintain_repos(&self) {
        let mut compacted = 0usize;
        let mut saved: u64 = 0;
        for r in self.registry.list().into_iter().filter(|r| r.bare && r.error.is_none()) {
            let dir = PathBuf::from(&r.path);
            let Some(aggressive) = self.maintainer.nightly_plan(&dir) else { continue };
            match self.maintainer.compact(&r.id, &dir, aggressive, false) {
                Ok(rep) => {
                    self.registry.evict(&r.id);
                    compacted += 1;
                    saved += rep.before_bytes.saturating_sub(rep.after_bytes);
                }
                Err(e) => eprintln!("repo maintenance for {}: {e:#}", r.id),
            }
        }
        if compacted > 0 {
            eprintln!("repo maintenance: compacted {compacted} repo{} (saved {:.1} MiB)", if compacted == 1 { "" } else { "s" }, saved as f64 / 1_048_576.0);
        }
    }

    pub(crate) fn backup_dir(&self) -> PathBuf {
        self.ci.as_ref().and_then(|c| c.options.backup_dir.clone()).unwrap_or_else(|| self.state_dir.join("backups"))
    }

    /// Snapshot the database; keep the newest few. Returns the new file.
    pub(crate) fn backup_now(&self) -> Result<PathBuf> {
        let store = self.store()?;
        let dir = self.backup_dir();
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let m = Moment::utc(now());
        let path = dir.join(format!("neutrino-{:04}-{:02}-{:02}-{:02}{:02}.db", m.year, m.month, m.day, m.hour, m.minute));
        let _ = std::fs::remove_file(&path);
        store.backup_to(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        let keep = self.ci.as_ref().map(|c| c.options.backups_kept).unwrap_or(14).max(1);
        let mut old: Vec<PathBuf> = std::fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("neutrino-") && n.to_string_lossy().ends_with(".db")))
            .collect();
        old.sort();
        let excess = old.len().saturating_sub(keep);
        for p in old.into_iter().take(excess) {
            let _ = std::fs::remove_file(p);
        }
        Ok(path)
    }

    /// Whether today's snapshot (UTC) is still to be taken.
    pub(crate) fn backup_due(&self) -> bool {
        let m = Moment::utc(now());
        if (m.hour, m.minute) < (3, 30) {
            return false;
        }
        let today = format!("neutrino-{:04}-{:02}-{:02}-", m.year, m.month, m.day);
        !std::fs::read_dir(self.backup_dir()).map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&today))).unwrap_or(false)
    }
}
