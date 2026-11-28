//! Singleflight APFS-cloned checkout cache per `(repo, sha)`.
//!
//! When a workflow expands into N concurrent jobs (e.g. a build matrix or fan-out),
//! only the first job checks out the commit from git into `<state>/checkouts/<repo>/<sha>`.
//! Subsequent and concurrent jobs wait on the per-`(repo, sha)` singleflight lock
//! and receive an instant `clonefile(2)` copy into their isolated workspace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use neutrino_git::ThreadSafeRepository;
use tokio::sync::Mutex as AsyncMutex;

use super::workspace;

const COMPLETE_MARKER: &str = ".git/neutrino-checkout-complete";

/// Sanitize a repo id into a single safe directory component.
fn safe_segment(s: &str) -> Result<String> {
    if s.is_empty() || s == "." || s == ".." || s.contains('/') || s.contains('\\') || s.contains('\0') {
        bail!("invalid cache segment {s:?}");
    }
    Ok(s.to_string())
}

fn validate_sha(sha: &str) -> Result<String> {
    if sha.len() < 7 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid commit sha {sha:?}");
    }
    Ok(sha.to_ascii_lowercase())
}

/// Shared singleflight checkout cache keyed by `(repo, sha)`.
type CheckoutLocks = Mutex<HashMap<(String, String), Arc<AsyncMutex<()>>>>;

pub struct CheckoutCache {
    root: PathBuf,
    locks: CheckoutLocks,
}

impl CheckoutCache {
    pub fn new(root: PathBuf) -> Self {
        Self { root, locks: Mutex::new(HashMap::new()) }
    }

    fn key_lock(&self, repo: &str, sha: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.locks.lock().unwrap();
        if map.len() > 256 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        Arc::clone(map.entry((repo.to_string(), sha.to_string())).or_insert_with(|| Arc::new(AsyncMutex::new(()))))
    }

    fn entry_dir(&self, repo: &str, sha: &str) -> Result<PathBuf> {
        let r = safe_segment(repo)?;
        let s = validate_sha(sha)?;
        Ok(self.root.join(r).join(s))
    }

    /// Ensure `(repo, sha)` is materialized in the cache, then APFS-clone it into `dest`.
    /// Returns `Ok(true)` on a cache hit, `Ok(false)` when newly checked out.
    pub async fn materialize_to(&self, repo_handle: &ThreadSafeRepository, repo: &str, sha: &str, dest: &Path) -> Result<bool> {
        let cached = self.entry_dir(repo, sha)?;
        let lock = self.key_lock(repo, sha);
        let _guard = lock.lock().await;

        let marker = cached.join(COMPLETE_MARKER);
        if marker.is_file() {
            let _ = touch(&marker);
            let src = cached.clone();
            let dst = dest.to_path_buf();
            tokio::task::spawn_blocking(move || workspace::clone(&src, &dst)).await??;
            return Ok(true);
        }

        // Cache miss: check out into a staging directory under the repo cache dir,
        // write the completion marker inside `.git/`, rename atomically, then clone to `dest`.
        let parent = cached.parent().context("missing checkout cache parent")?.to_path_buf();
        tokio::fs::create_dir_all(&parent).await?;
        let nonce = std::time::SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = parent.join(format!(".tmp-{sha}-{nonce}"));
        let handle = repo_handle.clone();
        let sha_owned = sha.to_string();
        let tmp_clone = tmp.clone();
        let cached_clone = cached.clone();
        let dst = dest.to_path_buf();

        tokio::task::spawn_blocking(move || -> Result<()> {
            let _ = workspace::remove_tree(&tmp_clone);
            if let Err(e) = neutrino_git::forge::checkout_into(&neutrino_git::local(&handle), &sha_owned, &tmp_clone) {
                let _ = workspace::remove_tree(&tmp_clone);
                return Err(e.into());
            }
            let tmp_marker = tmp_clone.join(COMPLETE_MARKER);
            if let Some(p) = tmp_marker.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(&tmp_marker, b"1")?;
            if cached_clone.exists() {
                let _ = workspace::remove_tree(&cached_clone);
            }
            if std::fs::rename(&tmp_clone, &cached_clone).is_err() {
                // Another process or race won, or rename failed: fall back cleanly.
                if cached_clone.join(COMPLETE_MARKER).is_file() {
                    let _ = workspace::remove_tree(&tmp_clone);
                } else {
                    workspace::clone(&tmp_clone, &dst)?;
                    let _ = workspace::remove_tree(&tmp_clone);
                    return Ok(());
                }
            }
            workspace::clone(&cached_clone, &dst)?;
            Ok(())
        })
        .await??;

        Ok(false)
    }

    /// Evict old cached checkouts when a repo exceeds `max_per_repo` or total bytes exceed `max_bytes`.
    pub fn prune(&self, max_bytes: u64, max_per_repo: usize) -> Result<()> {
        let Ok(repos) = std::fs::read_dir(&self.root) else {
            return Ok(());
        };
        let mut all: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
        let cutoff_tmp = SystemTime::now().checked_sub(std::time::Duration::from_secs(3600)).unwrap_or(SystemTime::UNIX_EPOCH);

        for repo_entry in repos.flatten() {
            if !repo_entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(shas) = std::fs::read_dir(repo_entry.path()) else {
                continue;
            };
            let mut per_repo: Vec<(PathBuf, SystemTime, u64)> = Vec::new();
            for sha_entry in shas.flatten() {
                let path = sha_entry.path();
                let name = sha_entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(".tmp-") {
                    if let Ok(m) = sha_entry.metadata()
                        && m.modified().unwrap_or(SystemTime::UNIX_EPOCH) < cutoff_tmp
                    {
                        let _ = workspace::remove_tree(&path);
                    }
                    continue;
                }
                let marker = path.join(COMPLETE_MARKER);
                let modified = std::fs::metadata(&marker)
                    .or_else(|_| sha_entry.metadata())
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let bytes = workspace::size_of(&path);
                per_repo.push((path, modified, bytes));
            }
            // Newest first per repo.
            per_repo.sort_by_key(|e| std::cmp::Reverse(e.1));
            for (path, _, _) in per_repo.iter().skip(max_per_repo) {
                let _ = workspace::remove_tree(path);
            }
            per_repo.truncate(max_per_repo);
            all.extend(per_repo);
        }

        let mut total: u64 = all.iter().map(|e| e.2).sum();
        if total > max_bytes {
            // Evict oldest globally first.
            all.sort_by_key(|e| e.1);
            for (path, _, bytes) in all {
                if total <= max_bytes {
                    break;
                }
                if workspace::remove_tree(&path).is_ok() {
                    total = total.saturating_sub(bytes);
                }
            }
        }
        Ok(())
    }
}

fn touch(path: &Path) -> Result<()> {
    // Re-writing the 1-byte marker updates mtime cleanly without extra syscalls.
    std::fs::write(path, b"1")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "ada@example.com")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "ada@example.com")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[tokio::test]
    async fn concurrent_checkouts_singleflight_and_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join("repo.git");
        let work = dir.path().join("work");
        git(dir.path(), &["init", "--bare", bare.to_str().unwrap()]);
        git(dir.path(), &["init", "-q", "-b", "main", work.to_str().unwrap()]);
        std::fs::create_dir_all(work.join("src")).unwrap();
        std::fs::write(work.join("src/lib.rs"), "pub fn hi() -> i32 { 1 }\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "init"]);
        git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&work, &["push", "-q", "origin", "main"]);
        let out = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&work).output().unwrap();
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();

        let gix_repo = neutrino_git::gix::open_opts(&bare, neutrino_git::gix::open::Options::isolated()).unwrap().into_sync();
        let opened = gix_repo;
        let cache = Arc::new(CheckoutCache::new(dir.path().join("checkouts")));

        let mut tasks = Vec::new();
        for i in 0..4 {
            let c = Arc::clone(&cache);
            let h = opened.clone();
            let s = sha.clone();
            let ws = dir.path().join(format!("job-{i}/workspace"));
            tasks.push(tokio::spawn(async move {
                let hit = c.materialize_to(&h, "app", &s, &ws).await.unwrap();
                (hit, ws)
            }));
        }
        let mut hits = 0usize;
        let mut workspaces = Vec::new();
        for t in tasks {
            let (hit, ws) = t.await.unwrap();
            if hit {
                hits += 1;
            }
            workspaces.push(ws);
        }
        assert_eq!(hits, 3, "exactly one cold checkout and 3 APFS-cloned hits");

        // Mutating one job's workspace must never affect another job or the cache.
        std::fs::write(workspaces[0].join("src/lib.rs"), "MUTATED\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(workspaces[1].join("src/lib.rs")).unwrap(),
            "pub fn hi() -> i32 { 1 }\n"
        );

        // Clean working tree (no leaked files outside .git).
        let ls = Command::new("git").args(["status", "--porcelain"]).current_dir(&workspaces[2]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&ls.stdout).trim(), "");

        // Prune with max_per_repo = 0 removes cached copy.
        cache.prune(u64::MAX, 0).unwrap();
        assert!(!dir.path().join("checkouts/app").join(&sha).exists());
    }
}
