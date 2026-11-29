<div align="center">

<img src="design/icon-macos-1024.png" width="96" alt="Neutrino icon" />

# Neutrino

**A self-hosted Git forge, semantic code reviewer, and hardware-isolated CI/CD runner — built in Rust and native SwiftUI for macOS & iOS.**

[![macOS 15+](https://img.shields.io/badge/macOS-15%2B-000000?style=flat-square&logo=apple&logoColor=white)](docs/ARCHITECTURE.md)
[![iOS 18+](https://img.shields.io/badge/iOS-18%2B-000000?style=flat-square&logo=apple&logoColor=white)](apps/iOS)
[![Rust + gitoxide](https://img.shields.io/badge/Engine-Rust_%2B_gitoxide-7A89FF?style=flat-square)](crates/)
[![SwiftUI](https://img.shields.io/badge/Apps-SwiftUI_macOS_%26_iOS-4BC3F7?style=flat-square)](apps/)
[![Graviton CI](https://img.shields.io/badge/CI-Graviton_Micro--VMs-34D399?style=flat-square)](#ci)

[Why Neutrino](#why-neutrino) · [Benchmarks & CI](#measured-performance--ci-acceleration) · [Comparison](#how-neutrino-compares) · [The 4-Tab iPhone App](#the-iphone-app) · [Quick Start](#running-it) · [CI Workflows](#ci) · [Architecture](docs/ARCHITECTURE.md)

</div>

---

Neutrino replaces the hosted parts of GitHub you pay for — bare repositories, pull requests, semantic diff review, CI/CD, build caches, encrypted secrets, and deploy gates — on your own Macs. A fast in-process Rust engine built on [`gitoxide`](https://github.com/Byron/gitoxide) and SQLite handles reads and orchestration, `ntr` acts as a drop-in Git + Forge CLI, and native macOS and iOS SwiftUI apps keep you connected anywhere.

---

## Why Neutrino

- **In-Process `gitoxide` Speed + Drop-In `ntr` CLI:** Instant local repo reads (history, graph lanes, commit details, histogram diffs via `imara-diff`) with sub-`10 ms` latency, plus `ntr` passing unknown commands seamlessly to `git`.
- **Semantic Diff Review & AI Verification Receipts:** Pull requests feature Tree-sitter syntax spans across 10 languages, intra/cross-file AST move detection, formatting & import-sort noise folding, call-graph **Review Tour** ordering, version-to-version interdiffs, stacked PRs (`ntr stack`), and deterministic **Verification Receipts** showing symbol deltas, lockfiles, security paths, and attestation counts.
- **Hardware-Isolated, Ultra-Fast CI on Graviton (Items A–K):** Every CI job runs in its own Linux VM on Graviton (or `runs-on: host` for Xcode/signing, or `runs-on: nexus` for Windows/GPU). Accelerated with singleflight `clonefile(2)` checkouts, parallel startup, detached O(1) teardown, LPT + backfill scheduling, isolated `/dev/vdc` cache disks (`cache-disk: auto`), `.vzsave` warm VM templates (`~630 ms` restore), built-in `sccache`/CAS HTTP proxy, Shadow CI seed promotion, opt-in Ed25519 provenance memoization, and multi-Mac overflowing (`--graviton-workers`).
- **Snapshot-on-Fail Time-Travel Debugging:** Mark workflow steps `snapshot-on-fail: true` (or `timeout-snapshot`) to freeze exact failed VM memory & overlay state and attach an interactive shell later with `ntr run attach` or one click in the Mac app.
- **Encrypted Vault, JIT Tokens & Hardware SLSA L3 Provenance:** Secrets are sealed with `XChaCha20-Poly1305` (with Keychain master key, log secret masking including base64 forms, auto-expiring `jit_token` secrets, and Touch ID break-glass reveal). Merges, CI runs, and approvals emit Ed25519 + Secure Enclave SLSA L3 attestations stored under `refs/neutrino/attestations/<sha>`.
- **Seamless GitHub Migration & Sync:** `ntr import` and `scripts/move-in.sh` migrate repos onto your server and safely mirror pushes back to GitHub automatically without clobbering upstream commits.
- **4-Tab Native iPhone App + Secure Enclave Face ID Approvals:** Manage your Inbox, browse repos/code/READMEs/commits, inspect PR tours & diffs with inline notes, dispatch CI & share artifacts, and sign merges, deploy approvals, cancels, and secret reveals with your iPhone's Secure Enclave key after Face ID.

---

## Measured Performance & CI Acceleration

### Git Engine Benchmarks (Apple Silicon, Release Build)

| Benchmark | Warm Latency | Cold Latency / Notes |
|---|---|---|
| First page of history (`100` commits), `git.git` (`78k` commits) | **8 ms** | `48 ms` cold |
| Same query across every branch & tag (`git.git`) | **73 ms** | Includes full lane & ref resolution |
| Search messages, authors & hashes (`git.git`, first `20` hits) | **21 ms** | Verified line counts match `git diff --histogram` |
| Typical workspace repos (up to `1.3k` commits) | **< 3 ms** | Near-instant switching & search |

### CI Acceleration Architecture (Phases 1–4)

| Optimization | Mechanism | Measured Impact / Benefit |
|---|---|---|
| **APFS Checkout Cache** | Singleflight bare/workspace mirror + `clonefile(2)` | Eliminates repeated `git clone` / fetch overhead across jobs & retries |
| **Scheduler & Teardown** | Parallel job startup, detached O(1) teardown, LPT + 30s backfill, auto CPU/RAM budget | Instant slot release & higher multi-job packing density |
| **Persistent `/dev/vdc` Cache Disks** | `cache-disk: auto` sparse `64 GiB` ext4 mounted at `/cache` + PR/trusted isolation | Native block-speed Cargo/npm/pnpm/Go/pip/uv caches (no `virtiofs` stat penalty); `vault.rs` CI suite dropped **44.73s → 4.40s** (~10x) |
| **`.vzsave` Warm CI Templates** | Secret-free `setup:` + live RAM snapshot & `/workspace` `remount_share` | Restores pre-warmed toolchains & DBs in **~630 ms** |
| **Built-in Build-Cache Proxy & Shadow Promotion** | HTTP/1.1 `sccache`/CAS server (ro/rw scoped tokens) + Shadow CI `shadow.img` seed | Shares compiled artifacts across isolated VMs & pre-warms pushed CI from local edits |
| **Path Filtering & Memoization** | Per-job `paths:` / `paths-ignore:` + opt-in verified Ed25519 provenance reuse (`memoize: true`) | Skips unaffected jobs or reuses verified test results in `0 ms` |
| **Multi-Mac Burst Pool** | `--graviton-workers` over pinned TLS (`UploadWorkspace` / `DownloadArtifact`) | Automatically overflows excess CI queue across paired desktop Macs |

---

## How Neutrino Compares

| Feature | **Neutrino** | GitHub (+ Actions) | Gitea / Forgejo | GitLab Self-Hosted |
|---|---|---|---|---|
| **Architecture / Footprint** | Single Rust daemon (`gitoxide` + SQLite) + native SwiftUI apps | Cloud SaaS | Go monolith + web UI | Rails + PostgreSQL + Redis + Gitaly + Runners |
| **Hardware-isolated VM CI per job** | Default (`Graviton` micro-VM per job) | Cloud VMs (metered minutes) | Docker / host runners | Docker / Kubernetes runners |
| **Native Apple Silicon macOS & iOS Apps** | macOS (`⌘K`, diff, stacks) + 4-tab iOS app + Widgets | Official GitHub Mobile + web | Community / Web | Web UI |
| **Hardware Biometric Approvals** | iPhone Secure Enclave P-256 + Face ID per merge/deploy/secret reveal | Password / WebAuthn session | Web session / MFA | Web session / MFA |
| **Semantic Review & Stacked PRs** | AST move detection, Review Tour, Verification Receipts, `ntr stack`, interdiffs | Basic diffs (third-party for stacks) | Basic diffs | Basic diffs |
| **Built-in Cache Disks & Warm Snapshots** | `/dev/vdc` ext4 + `.vzsave` RAM templates + HTTP `sccache`/CAS proxy | External Actions cache | Manual setup | External S3/GCS cache |
| **Snapshot-on-Fail VM Debugging** | Freeze exact failed VM RAM/disk & `ntr run attach` | SSH action plugins | Manual debug steps | Web terminal during live job |
| **GitHub Mirroring & Backups** | Bidirectional-safe auto mirror + nightly verified SQLite snapshots | N/A | Pull/Push mirror | Pull/Push mirror |

---

## Layout

```text
crates/
  neutrino-proto   Wire types for the control API, JSON lines with request ids
  neutrino-diff    Histogram line diffs, hunks, Tree-sitter syntax & AST move highlights (imara-diff)
  neutrino-git     Git engine: reads via gitoxide (refs, graph lanes, commits, diffs, status);
                   writes via git; forge.rs handles merges, interdiffs, stacks & receipts
  neutrino-store   Server SQLite database: PRs, versions, notes, rules, overrides, runs, jobs, provenance
  neutrino-ci      Workflow YAML parser, ${{ }} expressions, triggers, matrix, DAG & LPT planner, cron
  neutrino-vault   XChaCha20-Poly1305 secret sealing, Keychain master key, JIT tokens, log masking
  neutrino-remote  Pinned TLS endpoint: certificate, pairing codes, device tokens, Bonjour
  neutrinod        Daemon (--server or workstation): registry, Unix socket + TLS, CI, Shadow CI, hooks
  ntr              Unified CLI client & git pass-through wrapper
apps/
  project.yml      XcodeGen spec -> Neutrino.xcodeproj (generated, not committed)
  NeutrinoKit/     Swift package: wire mirror, socket & TLS client, demo data, Stratus theme
  Mac/             macOS app (Stratus pitch-black UI): Code, Changes, History, Branches, PRs, Runs, Secrets, ⌘K
  iOS/             4-tab iPhone app: Inbox, Repos (code/PRs/runs/branches/rules), CI & Graviton telemetry, Server & Vault
  iOSNotify/       Notification service extension: swaps push placeholder for server-fetched text
  Widget/          macOS & iOS WidgetKit extension: workspace KPIs, Inbox widgets & Lock Screen widgets
design/            App icon sources; make-icons.sh renders them into the asset catalog
scripts/
  dev-neutrinod.sh         Build and run the daemon in the foreground (pass --server for the server)
  install-launch-agent.sh  Run neutrinod at login (--server on the server, --uninstall to remove)
  deploy-server.sh         Build, sign and copy neutrinod and ntr to the server, then restart it
  server-flags.sh          Set the flags the server's neutrinod starts with (executors, budget, backups)
  move-in.sh               Move working copies' repositories from GitHub to the server
```

---

## Running it

```bash
scripts/dev-neutrinod.sh                        # in one terminal
cargo run -q -p ntr -- repo add ~/code/myrepo   # register a working copy (any folder inside one)
cargo run -q -p ntr -- repos
cd ~/code/myrepo
cargo run -q -p ntr -- history --all -n 30      # read by neutrinod, with its graph
cargo run -q -p ntr -- branches                 # with ahead and behind
cargo run -q -p ntr -- unstage README.md        # or: discard, which keeps a copy
cargo run -q -p ntr -- watch                    # print change events as they happen
```

`ntr` is one command for everything. Whatever it doesn't know itself is `git`'s, run in its place with the same arguments, so its pager, prompts, aliases and exit code are `git`'s own: `ntr status`, `ntr commit -m …`, `ntr rebase -i main`, `ntr push`. Server commands (`pr`, `runs`, `run`, `secret`, `var`, `env`, `rules`, `mirror`, `inbox`, `ci` and the rest) run on the server: on a workstation, `ntr` sends them over SSH to the server its working copy's origin is on (`ssh://my-server/…`), naming the hosted repository by its path there, so from any working copy `ntr pr list` lists that repository's pull requests. Outside one, it uses `git config --global neutrino.server` (or `$NEUTRINO_SERVER`). On the server itself they run locally, as before.

```bash
git config --global neutrino.server my-server   # once, for commands outside a working copy
ln -s ~/.neutrino/bin/ntr ~/.local/bin/ntr      # or anywhere on your PATH
cd ~/code/myrepo
ntr status && ntr commit -am "Fix the README" && ntr push   # git
ntr pr create my-branch -t "Fix the README"                 # the server
ntr runs                                                    # the server
```

---

## The server

On your build server (any Mac that's always on):

```bash
scripts/install-launch-agent.sh --server   # neutrinod --server at login
ntr pair                                   # a one-time code and the server's fingerprint
ntr host myapp                             # or let the app create repos when publishing
ntr devices                                # paired devices; `devices revoke ID` forgets one
```

The server keeps hosted repos in `~/.neutrino/repos/<name>.git` and listens for paired devices on TCP 7844 with TLS (optionally advertised over Bonjour as `_neutrino._tcp`). Pushes and fetches don't go through it: they use git over SSH (`ssh://my-server/Users/you/.neutrino/repos/myapp.git`), so Remote Login must be on and your SSH key in its `authorized_keys`. Each hosted repo's `pre-receive` and `post-receive` hooks call `neutrinod hook`, which tells the daemon what landed; the first branch pushed to an empty repo becomes its default, and the commit-graph is refreshed after each push.

In the Mac app, choose **Pair with server** in the sidebar, pick the server (or type its address), check the fingerprint against `ntr pair`, then enter the code. The app pins that certificate and keeps its token in the Keychain; the server stores only token hashes. A paired device can read hosted repos, create them and follow pushes; it can't touch the server's working copies or paths, or manage pairing. **Publish** creates a hosted repo, adds it as the remote and pushes the current branch; **Fetch** and **Push** in the header do the rest.

### Moving in from GitHub

```bash
ntr import flux --from git@github.com:you/flux.git       # on the server
ntr mirror                                               # each mirror: ok, pending or failing
ntr -r flux mirror now                                   # copy now and wait (or: set URL, off)
scripts/move-in.sh ~/code/flux ~/code/nexus              # on the MacBook: all of the below
```

`ntr import` creates a hosted repository from another one's branches and tags (not GitHub's pull request refs) with the same default branch; nothing is left behind if the copy fails. Unless told `--no-mirror`, it then copies the repository back to where it came from after every push: every branch and tag, with branches and tags deleted here deleted there too, so GitHub holds a full copy that's at most a push behind. The copy runs in the background after the push has landed; pushes meanwhile fold into one more. One that fails is tried again every ten minutes, and the first failure goes to the phone.

A copy never overwrites what only GitHub has. It first fetches GitHub's branches and tags into `refs/mirror/` on the server, then moves each one there only when GitHub's tip is already in the server's history, or GitHub hasn't moved since the last copy (so a rebase pushed to the server still goes through). If GitHub has commits the server doesn't (a collaborator's push, a pull request merged on github.com), that branch is left alone, the mirror shows as failing with which branch and what to run, and the rest are copied:

```bash
git fetch origin refs/mirror/heads/main && git merge FETCH_HEAD && git push
```

A branch deleted on the server is deleted on GitHub only if the last copy put it there and it hasn't moved since; one made on GitHub stays, and `ntr mirror` lists it. Every update is leased on what the copy saw, so a push to GitHub in the middle of one fails it rather than being lost. The mirror's URL is in the hosted repository's own git config (`neutrino.mirror`) and the last copy's outcome beside it, in `neutrino-mirror.json`. The server pushes with its own SSH key, so that key must be able to push to the GitHub repository.

`scripts/move-in.sh DIR…` does a whole working copy from the MacBook: the server imports its GitHub repository under the same name (a repository someone else owns is imported without the mirror), `origin` is pointed at the server, the GitHub URL stays as the `github` remote, and it lists the branches with commits still to push. `--dry-run` says what it would do; `--disable-actions` turns GitHub Actions off for what it imports, so the copies pushed there don't start workflows (and use minutes). Workflows move by hand: copy a translation into the repository's `.neutrino/workflows/`. [docs/examples](docs/examples) has them for flux, nexus, Prism, Neutron and Proton, with a note at the top of each file on what changed. Each repository's macOS and Windows jobs are in a `native.yml` that runs for version tags and when started by hand, since host jobs need `--host-executor` and every Nexus job is a ticket to accept.

### Pull requests and branch rules

They live on the server, in `~/.neutrino/neutrino.db`. From the app (**Pull requests**, `⌘4`), the iOS app, or on the server with `ntr`:

```bash
ntr -r myapp pr create feature -t "Add the thing"   # into the default branch
ntr -r myapp pr show 1                               # versions, files, commits, notes, receipt
ntr -r myapp pr note 1 src/main.rs 42 "Why this?"    # --old for a removed line
ntr -r myapp pr merge 1 -s squash -d                 # merge|squash|rebase|ff, -d deletes the branch
ntr -r myapp stack list                              # stacked pull requests
ntr -r myapp stack sync 1                            # cascade-rebase stack
ntr -r myapp rules set main                          # PRs only, no force-push, no delete
ntr -r myapp rules overrides
```

Each push to an open pull request's branch is a new version, kept alive by `refs/pull/N/head` so force-pushes don't lose what a note was written on. Notes are anchored to a line of the version they were written on and followed through later versions; one whose line changed shows as outdated. A local repo shows the pull requests of the hosted repo its remote points at.

Merges happen in the bare repo (`merge-tree`, `commit-tree`, then `update-ref` with the old value, so a racing push wins and the merge fails cleanly). They're committed as the repo's `user.name` if set, else as the source branch's author; a rebase keeps each commit's author and date. Pushing a merge you made locally marks the pull request merged.

Rules guard branches by name or pattern (`release/*`): no direct pushes, no force-pushes, no deletes, each optional. The pre-receive hook enforces them. `git push -o neutrino-override="why"` gets past one, and the override is recorded. While a repo has rules its hook refuses pushes if neutrinod is down; without rules a push lands regardless.

### CI

Workflow files live in `.neutrino/workflows/*.yml` and are Actions-shaped, with `run:` steps only (checkout is built in):

```yaml
name: ci
on:
  push: { branches: [main] }
  pull_request: {}
  workflow_dispatch: {}
jobs:
  test:
    image: rust:1.85               # runs-on: graviton is the default
    resources: { cpus: 4, memory: 6G }
    timeout-minutes: 20
    strategy: { matrix: { toolchain: [stable, nightly] } }
    steps:
      - run: cargo test --workspace
      - name: Clean up
        if: failure()
        run: echo "${{ matrix.toolchain }} failed"
```

**Supported workflow keys & expressions:**  
`on` (push with branch, tag and `paths`/`paths-ignore` filters, `pull_request` with branch and path filters, `workflow_dispatch`, `schedule`), per-job `paths`/`paths-ignore`, `env` at every level, `needs`, `if` with `success() failure() always() cancelled()`, `strategy.matrix` with `include` and `exclude`, `timeout-minutes` and `idle-timeout-minutes`, `continue-on-error`, `working-directory`, `environment`, `concurrency` (workflow and job, with `cancel-in-progress`), `cache`, `artifacts`, `services`, `warm-cache`/`setup:` (secret-free `.vzsave` warm VM templates), `cache-disk: auto|true|false` (default `auto` for Graviton jobs, attaching an isolated APFS-cloned `/dev/vdc` ext4 disk at `/cache` with auto-injected `CARGO_TARGET_DIR`, `CARGO_HOME`, `NPM_CONFIG_CACHE`, `PNPM_STORE_DIR`, `GOCACHE`, `GOMODCACHE`, `PIP_CACHE_DIR`, and `UV_CACHE_DIR`), `memoize: true|false` (opt-in default `false`, also configurable per repo via `GetCiSettings`/`SetCiSettings` for `0 ms` content-addressed Wave 5A Ed25519 provenance reuse), `snapshot-on-fail` / `timeout-snapshot` / `snapshot-retention-days`, and `${{ }}` with the `neutrino`, `env`, `matrix`, `needs`, `vars` and `secrets` contexts and `hashFiles()`. `uses:` is refused; `outputs` is read and warned about.

```yaml
jobs:
  build:
    image: rust:1.85
    cache:
      - key: cargo-${{ hashFiles('Cargo.lock') }}
        path: [target, .cargo]          # inside the workspace; set CARGO_HOME=.cargo
        restore-keys: [cargo-]
    artifacts: [target/release/app]
    services: { db: { image: postgres:17, env: { POSTGRES_PASSWORD: dev } } }   # $DB_HOST
  deploy:
    needs: build
    environment: production             # its secrets; waits for approval if it needs one
    concurrency: production
    steps:
      - run: ./deploy.sh
        env: { TOKEN: "${{ secrets.DEPLOY_TOKEN }}" }
```

Each job checks its commit out into `~/.neutrino/runs/<run>/<job>/workspace` using a singleflight base-clone cache and `clonefile(2)` CoW copies, starts a container named `ntr-…` through Graviton with the workspace at `/workspace` (or restores a matching `.vzsave` warm snapshot when configured), and runs each step over a persistent exec session with `sh -e`. Output streams with coalesced database flushes to `runs/<run>/<job>.log` (gzip-compressed on exit), and the database keeps where each step's part starts and ends. Afterwards the container slot is released immediately while teardown and workspace deletion finish asynchronously in the background. A step past its timeout, or a cancelled run, stops the container. A reaper removes `ntr-` containers and workspaces no job owns, at start and every minute; jobs that were running when `neutrinod` stopped are tried once more.

Caches include both workspace folders (saved after a passing job and restored with APFS clones up to `--ci-cache 10G`), persistent per-repo/language `/dev/vdc` cache disks (`cache-disk: auto` by default, isolated between protected branches and pull requests), and Neutrino's built-in HTTP/1.1 `sccache`/CAS build-cache proxy. Eligible single-job Shadow CI runs automatically warm the shared cache disk and `shadow.img` seed on success. Artifacts are copied out after the job and kept with its logs for `--retention-days 30`. Schedules are cron lines in UTC, run on each repo's default branch. Services start before the job's container, through Graviton, and the job reaches each at `<NAME>_HOST`.

CI automatically scales its host budget from available CPU/RAM (or uses `--ci-cpus` / `--ci-memory` when set) and schedules ready jobs with LPT ordering and 30s backfill, optionally bursting across remote Macs via `--graviton-workers`; a job that asks for more than the whole budget fails at once. Graviton is found at its usual socket, or `--graviton-socket`.

```bash
ntr -r myapp runs                       # newest first; --pr N for one pull request's
ntr -r myapp run show 12                # jobs and steps
ntr -r myapp run logs 12 -j test -f     # follow a job's output
ntr -r myapp run cancel 12              # or: rerun 12, start ci -b main
ntr -r myapp run attach 12 -j test      # attach interactive shell to frozen failure VM
ntr -r myapp workflows -b main          # the files on a branch, checked
ntr -r myapp ci                         # Graviton, the budget, what's queued
ntr -r myapp rules set main --check ci  # merging into main needs ci to pass
ntr -r myapp run approve 12             # let a job waiting on its environment run (or: reject)
ntr -r myapp run artifacts 12           # then: run download 12 build/target/release/app
```

### Where jobs run

| `runs-on` | Where | Isolation | Notes |
|---|---|---|---|
| `graviton` (default) | A Linux arm64 VM on the server (or `--graviton-workers` pool) | A VM per job | Needs `image:`; `/dev/vdc` cache disk, `.vzsave`, services |
| `host` | The server's macOS, as processes | None | For Xcode, signing, simulators; off unless `--host-executor` |
| `nexus` | A Nexus node (for Windows and GPU workers) | Nexus's | `nexus: { node, accelerator, gpu-memory }`; no secrets |

Host jobs run in a fresh checkout in their own process group, so a timeout or a cancel takes the whole tree, with Homebrew's and your usual tool folders on the `PATH`. They can read anything your account on the server can, so keep them for your own repositories.

Nexus jobs go to the coordinator the way `nexus cpu` does: Neutrino packs the commit with a singleflight base-tar cache, a small Python driver and the job's steps (each in its own `shell:` of `bash`, `sh`, `cmd`, `pwsh` or `powershell`), uploads it, submits it, follows its log, turning the driver's markers back into steps, and fetches the artifacts from the job's outputs. Nexus mirrors jobs and their logs to Firestore, so Neutrino refuses to send secrets: give such jobs variables. The server needs a Nexus token (`--nexus-token-file`; `--nexus-coordinator` if it isn't on the same Mac). With the request-only token every job is a ticket that waits for your Accept in Nexus, and can't be stopped from Neutrino; the full token runs them straight away.

```bash
scripts/server-flags.sh my-server -- --host-executor --nexus-token-file ~/.duet/neutrino-token
ntr ci                                   # on the server: which executors are on
```

### Secrets, variables, provenance & backups

```bash
ntr vault setup                            # on the server, once: prints the recovery code
echo -n "$TOKEN" | ntr -r myapp secret set DEPLOY_TOKEN --env production
ntr secret set NPM_TOKEN --global          # typed without echo
ntr -r myapp secret set SHORT_KEY --jit --ttl 900
ntr -r myapp secret list                   # names only, never values
ntr -r myapp secret reveal DEPLOY_TOKEN    # break-glass reveal (audited + Face ID on iOS)
ntr -r myapp var set REGION eu
ntr -r myapp env set production --approval --branch main
ntr -r myapp provenance show HEAD          # inspect SLSA L3 attestations
ntr -r myapp provenance verify HEAD        # verify Ed25519 + Secure Enclave signatures
ntr backup                                 # a database snapshot now
```

Secrets are sealed with XChaCha20-Poly1305 under one master key, bound to their name and scope so a sealed value can't be moved to another; the key is in the server's login Keychain (`--vault-key-file` keeps it in a file instead). The recovery code `ntr vault setup` prints is that key: write it down away from the server, since with a database backup it's what opens the secrets anywhere else (`ntr vault recover`). Secret values are masked in logs (plaintext, base64, and per-line, even across chunk boundaries). Deploy approvals and secret reveals can be protected with hardware P-256 + Secure Enclave signatures, and `jit_token` secrets auto-purge when the environment job finishes.

The database is snapshotted every night after 03:30 UTC to `--backup-dir` (default `~/.neutrino/backups`), keeping the last 14. Secrets in a snapshot stay sealed; the recovery code opens them. To keep copies off the server, start the workstation's `neutrinod` with `--copy-backups-from my-server`: when it starts and every hour it asks the server over SSH for its snapshots (`ntr backups --paths`), copies the ones it's missing to `~/.neutrino/server-backups/`, checks each is an SQLite file, and keeps the newest 14. A laptop that was away catches up when it's back.

```bash
scripts/install-launch-agent.sh -- --copy-backups-from my-server   # on the workstation
ntr backups                                                         # the copies, and the last copy
```

---

## The iPhone app

```bash
cd apps && xcodegen generate && open Neutrino.xcodeproj   # scheme NeutrinoIOS
```

Pair it like the Mac app: on the server run `ntr pair`, pick the server on the phone (or type its address), check the fingerprint, enter the code. Pairing creates a P-256 key in the phone's Secure Enclave, usable only after Face ID or passcode, and registers its public half with the server (once: a device can't swap its key later). Approving, turning down, merging, cancelling runs, and revealing Vault secrets from the phone are signed with a timestamp + random nonce (`SIGNATURE_WINDOW_SECS` bounded, replay-checked), so the server refuses unsigned sensitive requests once a key is registered. `ntr devices` lists signing devices.

The iPhone app (`PhoneTabShell`) provides four full tabs matching the Mac app's Stratus pitch-black design:

| Tab | Capabilities |
|---|---|
| **Inbox** | Top live KPI strip (`Waiting`, `Ready`, `Open PRs`, `Runs`), Face ID **Approve / Turn down** deploy gates, PRs ready to merge, open PRs, recent CI runs, activity events, and deep links into every entity. |
| **Repos** | Searchable hosted repositories with swipe-to-pin (`AppGroup`-persisted) and `+ New Repository` creation. Opening a repo launches a 4-section hub: **Code** (branch/tag switcher, metrics, language bar, directory tree traversal, syntax-highlighted source viewer, rendered/raw Markdown toggle, root README), **Commits** (paginated searchable log + Ed25519 provenance verification + commit diffs), **Pulls** (Open/Closed + `+ New PR`, Verification Receipts, Stacked PRs + `Sync Stack`, Review Tour, Version Interdiffs, inline tap-to-comment notes + Resolve/Reopen, Face ID Merge, Close/Reopen), **Runs** (history + manual `workflow_dispatch`), plus menu sheets for **Branches & Tags**, **Branch Rules**, **Secrets & Vault**, and repo deletion. |
| **CI** | Live Graviton host telemetry card (daemon status, Nexus badge, live CPU & memory usage tiles, queued count), pending deploy approvals, and `All` / `Active` / `Failed` / `Passed` run filters; tapping a run supports duration, warnings, Rerun, Face ID Cancel, step timings/logs with follow + copy, Frozen VM CLI copy, and downloading & sharing CI artifacts. |
| **Server** | Server online/offline status, daemon `EngineInfo` (`version`, `role`, `repos`, `protocol`), fingerprint & Secure Enclave status, **Global Secrets & Variables Vault** (with Face ID `revealSecret`, JIT badges, add/delete secrets, variables & environments), APNs notification toggles, and unpairing. |

### Push Notifications & Widgets

Notifications need an APNs key from your Apple developer account (Keys, with Apple Push Notification service). The server seals it like a secret, so set up the vault first:

```bash
ntr notify setup --key AuthKey_ABC123.p8 --key-id ABC123 --team-id YOUR_TEAM_ID --topic dev.neutrino.ios
ntr notify test                            # to every phone that takes pushes
ntr notify                                 # what's set up, and who receives
```

The server pushes when a deploy starts waiting for approval and when a run fails. The push payload carries only `"Something needs you"` with an opaque id; `iOSNotify` fetches the real text directly over pinned TLS so repository names and branches never pass through Apple. Home Screen (`small`, `medium`, `large`) and Lock Screen (`circular`, `rectangular`, `inline`) WidgetKit widgets refresh via `group.dev.neutrino` and deep-link to `neutrino://pull/<repo>/<number>`, `neutrino://run/<repo>/<id>`, `neutrino://repo/<id>`, `neutrino://repos`, `neutrino://runs`, and `neutrino://inbox`.

---

## Working copies, Mac app & tests

Writes go through the `git` binary (Homebrew's, else Xcode's; `NEUTRINO_GIT` picks another), so hooks, signing and your identity apply, and `git`'s own checks stand: a switch that would overwrite uncommitted work is refused, and so is deleting an unmerged branch unless you force it. Discarding keeps a copy of the file as an object in the repo and notes it in `~/.neutrino/discarded.log`; `git cat-file -p <sha>` gets it back (until git prunes unreachable objects). Untracked files go to the Trash.

`ntr` picks the registered repo you're standing in, or `--repo ID` (or a repo's path, which is how a workstation names a hosted repo to the server). State lives in `~/.neutrino`; `NEUTRINO_HOME` and `NEUTRINO_SOCKET` move it. Socket paths are limited to 104 bytes.

```bash
cd apps && xcodegen generate && open Neutrino.xcodeproj
```

The Mac app connects to `neutrinod` when running and shows demo data otherwise, detecting daemon start/stop automatically. It uses Stratus's pitch-black UI with a Command Palette (`⌘K`), a collapsible root file tree in **Code**, **Shadow CI** live pill in **Changes**, and Desktop/Notification Center widgets. Shortcuts: `⌘O` add repository, `⌘R` reload, `⌘1`–`⌘6` switch sections, `⌘F` search, `↑`/`↓` walk commits, `⌘⇧D` full-width diff, `⌘⇧S` stage lines, `⌘↩` commit. **Baryon** also integrates Neutrino natively via `neutrino-mcp` (25 stdio MCP tools).

```bash
cargo test --workspace                                      # builds real repos with git in temp folders
swift test --package-path apps/NeutrinoKit
NEUTRINO_LIVE=1 swift test --package-path apps/NeutrinoKit   # drives a running neutrinod
NEUTRINO_LIVE_GRAVITON=1 cargo test -p neutrinod --test ci graviton
NEUTRINO_LIVE_GRAVITON=1 cargo test -p neutrinod --test vault graviton_services
```

---

## Wire protocol

One JSON object per line over the Unix socket or pinned TLS. Requests carry an `id`; answers carry the matching `id` so clients can multiplex concurrently (`crates/neutrino-proto` matched by `NeutrinoKit/Wire.swift`):

```json
{"id":7,"method":"log","params":{"repo":"nexus","all":true,"limit":50}}
{"id":7,"type":"log","data":{"commits":[...],"has_more":true,"lanes":3}}
{"id":8,"method":"cancel","params":{"id":7}}
```

---

## Known limits

- Paging deep into a long history re-walks from the top: page 200 of `git.git` (`skip: 20000`) takes `230 ms`.
- Merge commits list their changes against the first parent only.
- The diff cache is in memory and capped at `512` diffs; it isn't persisted on disk.
- The watcher skips common build folders (`target`, `node_modules`, `.build`, `DerivedData`, etc.) by name rather than `.gitignore`.
- The phone talks to the server directly (use Tailscale or LAN away from home; there is no cloud relay).
- Line staging uses raw working tree bytes without git clean filters (`LFS`, `CRLF`); files relying on them should be staged whole.
- Server: pushes go over SSH with your own keys (`BatchMode`, requiring an active SSH agent for passphrase-protected keys).
- Server: the TLS endpoint expects one pair or auth message first; premature messages disconnect the client.
- Pull requests: notes don't follow a file across a rename; comparing lists at most 250 commits; mergeability is evaluated per read.
- CI: Graviton guests are arm64 Linux (`linux/amd64` images require Rosetta in Graviton), and `/dev/vdc` ext4 cache disks mount at `/cache` when enabled. After a timeout or cancel the container stops, so `if: always()` steps after it don't run. Host jobs aren't recovered across a `neutrinod` restart. Nexus jobs support `if:` status functions but omit caches and services. Schedules don't backfill minutes the server was offline.
- Partial clones: un-fetched blob contents cannot be diffed; Neutrino reports the missing object without fetching.
- Mirrors sync branches and tags only (no Git LFS objects, GitHub issues, releases, or wikis). Commits pushed straight to GitHub pause that branch's mirror until merged on the server; mirror state is surfaced via `ntr mirror` and push alerts.
