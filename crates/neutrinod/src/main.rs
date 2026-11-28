use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

/// Neutrino's daemon. On a workstation it reads and changes the working
/// copies you register; with --server it also hosts repositories and answers
/// paired devices.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Where to listen. Default `$NEUTRINO_SOCKET`, else ~/.neutrino/neutrinod.sock.
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    /// Where to keep state. Default `$NEUTRINO_HOME`, else ~/.neutrino.
    #[arg(long)]
    state_dir: Option<PathBuf>,
    /// Run as the server: host repositories and accept paired devices.
    #[arg(long)]
    server: bool,
    /// Server: IP address to bind the TLS endpoint to (e.g. Tailscale IP).
    #[arg(long, default_value_t = IpAddr::V4(Ipv4Addr::UNSPECIFIED))]
    bind: IpAddr,
    /// Server: the TLS port for paired devices.
    #[arg(long, default_value_t = neutrino_proto::REMOTE_PORT)]
    port: u16,
    /// Server: don't open the network endpoint.
    #[arg(long)]
    no_remote: bool,
    /// Server: don't advertise over Bonjour.
    #[arg(long)]
    no_bonjour: bool,
    /// Server: display/Bonjour name for the remote endpoint instead of the system computer name.
    #[arg(long)]
    remote_name: Option<String>,
    /// Server: CPUs CI jobs may use at once (defaults to host cores - 2, min 4).
    #[arg(long)]
    ci_cpus: Option<u32>,
    /// Server: memory CI jobs may use at once, e.g. 512M, 6G (defaults to half host RAM, min 6G).
    #[arg(long)]
    ci_memory: Option<String>,
    /// Server: gravitond's socket. Default `$GRAVITON_SOCKET`, else Graviton.app's.
    #[arg(long)]
    graviton_socket: Option<PathBuf>,
    /// Server: multi-Mac Graviton CI workers (`none`, `auto`, or host1,host2).
    #[arg(long, default_value = "none")]
    graviton_workers: String,
    /// Server: caches kept at most (10G).
    #[arg(long, default_value = "10G")]
    ci_cache: String,
    /// Server: days to keep finished runs' logs and artifacts.
    #[arg(long, default_value_t = 30)]
    retention_days: u32,
    /// Server: days to keep frozen failure VM snapshots.
    #[arg(long, default_value_t = 3)]
    ci_snapshot_retention: u32,
    /// Server: total disk quota for frozen failure VM snapshots (e.g. 10G).
    #[arg(long, default_value = "10G")]
    ci_snapshot_quota: String,
    /// Server: where nightly database snapshots go. Default `<state>/backups`;
    /// an external disk or a synced folder keeps them off this Mac.
    #[arg(long)]
    backup_dir: Option<PathBuf>,
    /// Server: allow `runs-on: host` jobs, which run as plain processes on this
    /// Mac with no isolation. Only for repositories you trust.
    #[arg(long)]
    host_executor: bool,
    /// Server: a Nexus coordinator token, for `runs-on: nexus` jobs. With the
    /// request-only token every job is a ticket waiting for an Accept in Nexus.
    #[arg(long)]
    nexus_token_file: Option<PathBuf>,
    /// Server: the Nexus coordinator. Default `$NEXUS_COORDINATOR`, else http://127.0.0.1:7420.
    #[arg(long)]
    nexus_coordinator: Option<String>,
    /// Server: keep the vault's master key in this file instead of the Keychain.
    #[arg(long)]
    vault_key_file: Option<PathBuf>,
    /// Workstation: copy the server's nightly database snapshots from this SSH
    /// host (the server) into ~/.neutrino/server-backups, hourly.
    #[arg(long)]
    copy_backups_from: Option<String>,
    /// Server: run CI steps as plain processes on this Mac, with no isolation. For testing.
    #[arg(long, hide = true)]
    ci_unisolated: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run by git inside a push to a hosted repository (installed as its hooks).
    Hook {
        /// `pre-receive` or `post-receive`.
        kind: String,
        #[arg(long)]
        repo: String,
    },
}

fn main() -> Result<()> {
    let args = Args::parse();
    let socket = args.socket.clone().unwrap_or_else(neutrinod::socket_path);
    if let Some(Cmd::Hook { kind, repo }) = &args.command {
        std::process::exit(neutrinod::hosting::run_hook(kind, repo, &socket));
    }
    tokio::runtime::Runtime::new()?.block_on(run(args, socket))
}

async fn run(args: Args, socket: PathBuf) -> Result<()> {
    let state = args.state_dir.unwrap_or_else(neutrinod::state_dir);
    let options = neutrinod::Options {
        role: if args.server { neutrinod::Role::Server } else { neutrinod::Role::Workstation },
        remote_bind: args.bind,
        remote_port: if args.server && !args.no_remote { Some(args.port) } else { None },
        advertise: !args.no_bonjour,
        remote_name: args.remote_name.clone(),
        ci: neutrinod::ci::CiOptions {
            runner: if args.ci_unisolated {
                neutrinod::ci::Runner::Local(Default::default())
            } else {
                neutrinod::ci::Runner::Graviton(neutrinod::ci::Graviton {
                    socket: args.graviton_socket.clone().unwrap_or_else(neutrinod::ci::runner::graviton_socket),
                })
            },
            cpus: args.ci_cpus.map(|c| c.max(1)).unwrap_or_else(|| neutrinod::ci::CiOptions::default().cpus),
            memory_mib: match &args.ci_memory {
                Some(m) => neutrino_ci::workflow::parse_memory(m)
                    .ok_or_else(|| anyhow::anyhow!("--ci-memory {:?} should look like 512M or 6G", m))?,
                None => neutrinod::ci::CiOptions::default().memory_mib,
            },
            minute: std::time::Duration::from_secs(60),
            cache_mib: neutrino_ci::workflow::parse_memory(&args.ci_cache)
                .ok_or_else(|| anyhow::anyhow!("--ci-cache {:?} should look like 512M or 10G", args.ci_cache))?,
            build_cache_mib: neutrinod::ci::CiOptions::default().build_cache_mib,
            retention_days: args.retention_days.max(1),
            snapshot_retention_days: args.ci_snapshot_retention.clamp(1, 90),
            snapshot_quota_mib: neutrino_ci::workflow::parse_memory(&args.ci_snapshot_quota)
                .ok_or_else(|| anyhow::anyhow!("--ci-snapshot-quota {:?} should look like 512M or 10G", args.ci_snapshot_quota))?,
            backup_dir: args.backup_dir.clone(),
            backups_kept: 14,
            host: args.host_executor.then(neutrinod::ci::Local::default),
            nexus: match &args.nexus_token_file {
                Some(file) => {
                    let url = args
                        .nexus_coordinator
                        .clone()
                        .or_else(|| std::env::var("NEXUS_COORDINATOR").ok())
                        .unwrap_or_else(|| "http://127.0.0.1:7420".into());
                    Some(neutrinod::ci::nexus::Nexus::new(&url, file)?)
                }
                None => None,
            },
            graviton_workers: args.graviton_workers.parse()?,
        },
        copy_backups_from: args.copy_backups_from.clone().filter(|_| !args.server),
        vault: match &args.vault_key_file {
            Some(path) => neutrino_vault::KeyStore::File(path.clone()),
            None => neutrino_vault::KeyStore::Keychain,
        },
    };
    let daemon = neutrinod::Daemon::with(&state, options)?;
    eprintln!(
        "neutrinod {}{} ({}) listening on {}",
        env!("CARGO_PKG_VERSION"),
        option_env!("NEUTRINO_COMMIT").map(|c| format!(" at {}", &c[..12.min(c.len())])).unwrap_or_default(),
        if args.server { "server" } else { "workstation" },
        socket.display()
    );
    let shutdown = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    };
    neutrinod::serve(daemon, &socket, shutdown).await
}
