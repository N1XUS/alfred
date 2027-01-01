//! Alfred hub binary.

use alfred::api::{App, AppState};
use alfred::core::{recorder, storage::Storage, Context, Event, Hub, EVENT_STARTED};
use anyhow::{Context as _, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use serde_json::json;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

/// With musl's own allocator the hub's memory kept growing (about 3 MB an hour on a Pi 2) although
/// the same load stays flat on macOS and with mimalloc. Other platforms keep the system allocator.
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "alfred", version, about = "Fast, AI-native home automation hub")]
struct Cli {
    /// Configuration / data directory.
    #[arg(short, long, env = "ALFRED_CONFIG", default_value = "./data", global = true)]
    config: PathBuf,
    /// Seed the demo house (devices, floor plan) on a fresh data dir. Also `ALFRED_DEMO=1`.
    #[arg(long, global = true)]
    demo: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the hub (default).
    Run,
    /// Create a user (first user may be created from the UI instead).
    UserAdd {
        username: String,
        password: String,
        #[arg(long)]
        admin: bool,
        #[arg(long, default_value = "")]
        name: String,
    },
    /// Reset a user's password.
    Passwd { username: String, password: String },
    /// Print the effective configuration file path and exit.
    Check,
    /// Print the one-time onboarding setup code (needed to create the first account from
    /// another machine), or say that onboarding is already done.
    SetupCode,
    /// Restore a backup archive (from Settings → System → Backup) into the
    /// config dir. Stop the hub first; the current database is kept as
    /// `alfred.redb.pre-restore`. Encrypted archives (`.tar.gz.enc`) need
    /// `ALFRED_BACKUP_PASSWORD`.
    Restore { archive: PathBuf },
    /// MCP stdio bridge for AI clients (Claude Desktop, IDEs): stdin/stdout JSON-RPC
    /// ↔ the hub's `/api/mcp`. Logs go to stderr only.
    Mcp {
        #[arg(long, env = "ALFRED_URL", default_value = "http://127.0.0.1:8123")]
        url: String,
        /// MCP access token (Settings → AI & MCP).
        #[arg(long, env = "ALFRED_TOKEN", hide_env_values = true, required_unless_present = "list_tools")]
        token: Option<String>,
        /// Print the agent tool catalog (Markdown) and exit.
        #[arg(long)]
        list_tools: bool,
    },
    /// Create a release signing key: the secret goes to `--out` (owner-only, never overwritten), the public
    /// key is printed (put it in deploy/release-key.pub; scripts/release.sh bakes it into builds).
    ReleaseKeygen {
        #[arg(long)]
        out: PathBuf,
    },
    /// Sign a release manifest with the secret key file; prints the base64 signature.
    ReleaseSign {
        #[arg(long)]
        key: PathBuf,
        /// Fail unless the key's public half is this one (the key builds were made with).
        #[arg(long)]
        expect_public: Option<String>,
        /// Sign a build archive for manual upload in Settings → System (the `<file>.sig` next to it).
        #[arg(long)]
        upload: bool,
        file: PathBuf,
    },
    /// Print one of the systemd units / the update helper this build ships (`alfred.service`,
    /// `alfred-update.path`, `alfred-update.service`, `apply-update.sh`). The root update helper
    /// installs them from a build whose release signature it checked.
    #[command(hide = true)]
    HostFile { name: String },
    /// Voice tools (talk to a running hub's API).
    Voice {
        #[command(subcommand)]
        cmd: VoiceCmd,
    },
}

#[derive(Subcommand)]
enum VoiceCmd {
    /// Benchmark a pipeline's STT providers: latency p50/p95, WER, intent match, CPU.
    Bench {
        /// Pipeline id (default: preferred).
        #[arg(long)]
        pipeline: Option<String>,
        /// Directory of `<name>.wav` + `<name>.txt` clips (default: synthesize from your entities).
        #[arg(long)]
        corpus: Option<PathBuf>,
        /// Clips to synthesize when no corpus is given.
        #[arg(long, default_value_t = 20)]
        generate: usize,
        /// `stt.engine=PID` of a local STT service, to report its CPU time (repeatable).
        #[arg(long = "service-pid")]
        service_pid: Vec<String>,
        #[arg(long, env = "ALFRED_URL", default_value = "http://127.0.0.1:8123")]
        url: String,
        /// Admin access token (Settings → Account & tokens).
        #[arg(long, env = "ALFRED_TOKEN", hide_env_values = true)]
        token: String,
        /// Print the full JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Synthesize a corpus of command clips from your entities (pipeline TTS).
    Corpus {
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value_t = 20)]
        count: usize,
        #[arg(long)]
        pipeline: Option<String>,
        #[arg(long, env = "ALFRED_URL", default_value = "http://127.0.0.1:8123")]
        url: String,
        #[arg(long, env = "ALFRED_TOKEN", hide_env_values = true)]
        token: String,
    },
}

/// Installed hubs keep their data here (deploy/hub/alfred.service).
const INSTALLED_CONFIG: &str = "/var/lib/alfred";

fn main() -> Result<()> {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let config_is_default = matches.value_source("config") == Some(clap::parser::ValueSource::DefaultValue);
    // stdout belongs to the MCP protocol: handle the bridge before logging / config.
    if let Some(Cmd::Mcp { url, token, list_tools }) = &cli.cmd {
        if *list_tools {
            print!("{}", alfred::mcp::stdio::list_tools_markdown());
            return Ok(());
        }
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        return rt.block_on(alfred::mcp::stdio::run(url, token.as_deref().unwrap_or_default()));
    }
    match &cli.cmd {
        Some(Cmd::ReleaseKeygen { out }) => return release_keygen(out),
        Some(Cmd::ReleaseSign { key, expect_public, upload, file }) => return release_sign(key, expect_public.as_deref(), *upload, file),
        Some(Cmd::HostFile { name }) => {
            let body = alfred::update::host_file(name).with_context(|| format!("no such file: {name}"))?;
            print!("{body}");
            return Ok(());
        }
        // Before the config dir is created: `sudo -u alfred alfred setup-code` must not make `./data`.
        Some(Cmd::SetupCode) => return print_setup_code(&setup_code_dir(&cli.config, config_is_default)),
        _ => {}
    }
    std::fs::create_dir_all(&cli.config).with_context(|| format!("creating {}", cli.config.display()))?;
    // Config dir holds the database, TLS keys and backups: owner only.
    alfred::core::storage::restrict(&cli.config, 0o700);
    let cfg = alfred::config::FileConfig::load(&cli.config)?;

    let filter = EnvFilter::try_from_env("ALFRED_LOG").unwrap_or_else(|_| EnvFilter::new(&cfg.log));
    tracing_subscriber::registry().with(filter).with(tracing_subscriber::fmt::layer().compact()).with(alfred::logbuf::RingLayer).init();

    // Small thread pool: a Pi 2 has 4 cores and 1 GiB RAM.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(std::thread::available_parallelism().map(|n| n.get().min(4)).unwrap_or(2))
        .thread_stack_size(1024 * 1024)
        .enable_all()
        .build()?;

    match cli.cmd.unwrap_or(Cmd::Run) {
        Cmd::Run => {
            alfred::keepalive::install_panic_hook(&cli.config);
            let demo = alfred::integrations::demo_requested(cli.demo, std::env::var("ALFRED_DEMO").ok().as_deref());
            rt.block_on(run(cli.config, cfg, demo))?;
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
            if alfred::RESTART.load(Ordering::SeqCst) {
                tracing::info!("restart requested");
                restart();
            }
            Ok(())
        }
        Cmd::UserAdd { username, password, admin, name } => {
            let storage = Storage::open(&cli.config.join("alfred.redb"))?;
            let auth = alfred::auth::Auth::new(storage).with_setup_code_dir(&cli.config);
            // The first user is the owner (as with onboarding).
            let u = if auth.needs_onboarding() {
                auth.onboard(&username, &password, &name, None, true)?
            } else {
                auth.create_user(&username, &password, &name, admin)?
            };
            println!("created user {} (role: {})", u.username, u.role.as_str());
            Ok(())
        }
        Cmd::Passwd { username, password } => {
            let storage = Storage::open(&cli.config.join("alfred.redb"))?;
            let auth = alfred::auth::Auth::new(storage);
            let u = auth.users().into_iter().find(|u| u.username == username.to_lowercase()).context("user not found")?;
            auth.set_password(&u.id, &password)?;
            println!("password updated");
            Ok(())
        }
        Cmd::Restore { archive } => restore(&cli.config, &archive),
        Cmd::Voice { cmd } => rt.block_on(async {
            match cmd {
                VoiceCmd::Bench { pipeline, corpus, generate, service_pid, url, token, json } => {
                    alfred::voice::cli::bench(&url, &token, pipeline, corpus.as_deref(), generate, &service_pid, json).await
                }
                VoiceCmd::Corpus { out, count, pipeline, url, token } => alfred::voice::cli::corpus(&url, &token, pipeline, count, &out).await,
            }
        }),
        Cmd::Mcp { .. } | Cmd::ReleaseKeygen { .. } | Cmd::ReleaseSign { .. } | Cmd::HostFile { .. } | Cmd::SetupCode => Ok(()),
        Cmd::Check => {
            println!("config dir: {}\nhttp: {}:{}", cli.config.display(), cfg.http.bind, cfg.http.port);
            Ok(())
        }
    }
}

/// Config dir for `alfred setup-code`: as for `run`, except that without `-c` /
/// `ALFRED_CONFIG` (e.g. `sudo -u alfred alfred setup-code` from any directory: sudo drops the
/// environment) an installed hub's `/var/lib/alfred` is used when `./data` has no setup code.
fn setup_code_dir(config: &std::path::Path, is_default: bool) -> PathBuf {
    let installed = std::path::Path::new(INSTALLED_CONFIG);
    if is_default && !config.join(alfred::auth::SETUP_CODE_FILE).exists() && installed.is_dir() {
        return installed.to_owned();
    }
    config.to_owned()
}

fn print_setup_code(dir: &std::path::Path) -> Result<()> {
    match alfred::auth::read_setup_code(dir) {
        Ok(Some(code)) => {
            println!("{code}");
            eprintln!("Enter it on the hub's welcome screen to create the first account.");
        }
        Ok(None) if !dir.join("alfred.redb").exists() => {
            println!("No hub data in {} yet: start the hub, then run `alfred setup-code` again.", dir.display());
        }
        Ok(None) => println!("Onboarding is already done: sign in with the owner account (no setup code needed)."),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            anyhow::bail!(
                "cannot read {}: permission denied. Run it as the hub's user: `sudo -u alfred alfred setup-code`.",
                dir.join(alfred::auth::SETUP_CODE_FILE).display()
            )
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.join(alfred::auth::SETUP_CODE_FILE).display())),
    }
    Ok(())
}

/// Fail early, with a way out, when the archive can't be read (typically a file in a
/// home directory and `sudo -u alfred alfred restore …`).
fn check_archive_readable(archive: &std::path::Path) -> Result<()> {
    match std::fs::File::open(archive) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "backup.tar.gz".into());
            anyhow::bail!(
                "cannot read {}: permission denied for this user.\n\
                 Copy it somewhere the alfred user can read, e.g.:\n  \
                 sudo install -m 0644 {} /tmp/{name}\n  \
                 sudo -u alfred alfred -c {INSTALLED_CONFIG} restore /tmp/{name}\n\
                 or run the restore as root (restored files are then handed to the config dir's owner).",
                archive.display(),
                archive.display()
            )
        }
        Err(e) => Err(e).with_context(|| format!("opening {}", archive.display())),
    }
}

/// Restoring as root: hand the restored files to the config dir's owner (the hub's user).
#[cfg(unix)]
fn chown_like_dir(dir: &std::path::Path, path: &std::path::Path) {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let Ok(m) = std::fs::metadata(dir) else { return };
    fn walk(p: &std::path::Path, uid: u32, gid: u32) {
        let _ = std::os::unix::fs::lchown(p, Some(uid), Some(gid));
        if p.is_dir() && !p.is_symlink() {
            for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
                walk(&e.path(), uid, gid);
            }
        }
    }
    walk(path, m.uid(), m.gid());
}

fn restore(dir: &std::path::Path, archive: &std::path::Path) -> Result<()> {
    check_archive_readable(archive)?;
    let db = dir.join("alfred.redb");
    if db.exists() {
        // Fails if a running hub holds the database lock.
        drop(Storage::open(&db).context("database is in use; stop the hub before restoring")?);
    }
    let staging = dir.join(".restore");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    // Encrypted archives (.tar.gz.enc) are decrypted first; password from ALFRED_BACKUP_PASSWORD.
    let plain = dir.join(".restore-plain.tar.gz");
    let archive_plain = if alfred::core::backups::is_encrypted(archive) {
        let pw = std::env::var("ALFRED_BACKUP_PASSWORD").ok();
        alfred::core::backups::prepare_restore(archive, pw.as_deref(), &plain).context("set ALFRED_BACKUP_PASSWORD to the backup's encryption password")?;
        plain.as_path()
    } else {
        archive
    };
    let f = std::fs::File::open(archive_plain).with_context(|| format!("opening {}", archive.display()))?;
    // Regular files and directories only; absolute paths and `..` refused.
    let unpacked = alfred::core::backups::unpack_backup(flate2::read::GzDecoder::new(f), &staging).context("unpacking backup");
    let _ = std::fs::remove_file(&plain);
    unpacked?;
    let new_db = staging.join("alfred.redb");
    anyhow::ensure!(new_db.exists(), "archive has no alfred.redb; not an Alfred backup");
    alfred::core::backups::keep_update_settings(&staging.join("alfred.toml"), &dir.join("alfred.toml"))?;
    drop(Storage::open(&new_db).context("backup database is corrupt")?);
    if db.exists() {
        std::fs::rename(&db, dir.join("alfred.redb.pre-restore"))?;
    }
    for e in std::fs::read_dir(&staging)? {
        let e = e?;
        let to = dir.join(e.file_name());
        if to.is_dir() {
            std::fs::remove_dir_all(&to)?;
        } else if to.exists() {
            std::fs::remove_file(&to)?;
        }
        std::fs::rename(e.path(), &to)?;
        #[cfg(unix)]
        chown_like_dir(dir, &to);
    }
    std::fs::remove_dir_all(&staging)?;
    println!("restored {} into {}", archive.display(), dir.display());
    Ok(())
}

/// Re-exec ourselves (Unix) or exit 10 so a supervisor restarts us.
fn restart() -> ! {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if let Ok(exe) = std::env::current_exe() {
            let err = std::process::Command::new(exe).args(std::env::args_os().skip(1)).exec();
            eprintln!("re-exec failed: {err}");
        }
    }
    std::process::exit(10)
}

fn release_keygen(out: &std::path::Path) -> Result<()> {
    use std::io::{IsTerminal as _, Write as _};
    use std::os::unix::fs::OpenOptionsExt as _;
    let (secret, public) = alfred::update::keygen();
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(out)
        .with_context(|| format!("{} (refusing to overwrite an existing key)", out.display()))?;
    writeln!(f, "{secret}")?;
    println!("{public}");
    let where_public = if std::io::stdout().is_terminal() { "printed above" } else { "written to standard output" };
    eprintln!("Secret key written to {} (keep it offline and backed up; anyone with it can publish updates). Public key {where_public}.", out.display());
    Ok(())
}

fn release_sign(key: &std::path::Path, expect_public: Option<&str>, upload: bool, file: &std::path::Path) -> Result<()> {
    let secret = std::fs::read_to_string(key).with_context(|| format!("reading {}", key.display()))?;
    if let Some(p) = expect_public {
        anyhow::ensure!(alfred::update::public_of(&secret)?.trim() == p.trim(), "{} is not the key whose public half is baked into the builds", key.display());
    }
    let data = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    println!("{}", if upload { alfred::update::sign_upload(&secret, &data)? } else { alfred::update::sign(&secret, &data)? });
    Ok(())
}

async fn run(dir: PathBuf, cfg: alfred::config::FileConfig, demo: bool) -> Result<()> {
    tracing::info!("Alfred {} starting, config dir {}", env!("CARGO_PKG_VERSION"), dir.display());
    alfred::update::configure(cfg.update.clone());
    // A restore staged from Settings → System → Backups (already decrypted and checked).
    let pending = dir.join(alfred::core::backups::PENDING);
    if pending.exists() {
        match restore(&dir, &pending) {
            Ok(()) => tracing::warn!("restored backup staged before the restart"),
            Err(e) => tracing::error!("staged restore failed, starting with the current database: {e:#}"),
        }
        let _ = std::fs::remove_file(&pending);
    }
    // A selective reset staged from Settings → System → Reset (docs/reset.md).
    alfred::core::reset::apply_pending(&dir);
    // Counts this start; after repeated starts that did not last, start without integrations.
    let safe = alfred::keepalive::begin(&dir, std::env::var("ALFRED_SAFE_MODE").is_ok_and(|v| v == "1")).is_some();
    let storage = open_storage(&dir.join("alfred.redb"), &cfg.http)?;
    let first_boot = storage.get::<bool>("core/initialized")?.is_none();
    let hub = Hub::new(storage.clone(), dir.clone())?;
    hub.restore_states();

    let recording = recorder::spawn(
        hub.clone(),
        recorder::RecorderConfig {
            keep_days: cfg.recorder.keep_days,
            flush_interval: std::time::Duration::from_secs(cfg.recorder.flush_interval_secs.max(1)),
            exclude: cfg.recorder.exclude.clone(),
        },
    );

    alfred::core::statistics::spawn(hub.clone(), cfg.recorder.short_term_keep_days);
    alfred::core::backups::spawn(hub.clone());

    let integrations = alfred::integrations::IntegrationManager::new(hub.clone());
    // Safe mode: the UI, backups, updates and remote access only; nothing that talks to devices.
    // Fetchers saved before the SSRF guard keep reaching their local servers (#49).
    alfred::net_guard::migrate(&hub).await;
    if !safe {
        // The demo house only on request (`--demo` / `ALFRED_DEMO=1`), and only on a fresh data dir.
        integrations.start(first_boot && demo).await;
    }
    // After integrations so the current schedule blocks can be applied right away.
    let _climate_schedules = if safe { None } else { Some(alfred::core::climate_schedule::ClimateScheduler::start(hub.clone()).await) };
    alfred::house::register_services(&hub);
    alfred::onboarding::register_services(&hub);
    alfred::moves::register_services(&hub);
    let engine = alfred::automation::Engine::new(hub.clone());
    let mut _planners = None;
    if !safe {
        engine.start().await?;
        let learning = alfred::learning::Learning::start(hub.clone(), engine.clone()).await;
        let brief = alfred::brief::Brief::start(hub.clone(), engine.clone());
        let charge = alfred::smart_charge::SmartCharge::start(hub.clone());
        let mow = alfred::smart_mow::SmartMow::start(hub.clone());
        alfred::savings::Savings::start(hub.clone(), engine.clone());
        _planners = Some((learning, brief, charge, mow));
    }
    alfred::update::start_checker(hub.clone());
    let plugins = alfred::plugins::PluginManager::new(hub.clone());
    if !safe {
        plugins.start().await;
    }
    let ai = alfred::ai::Assistant::new(hub.clone(), engine.clone());
    if !safe {
        alfred::replace::finish_pending(&ai.toolbox);
    }
    {
        // Setup interview: free-form descriptions go to the AI provider when one is set up.
        let ai = Arc::downgrade(&ai);
        alfred::onboarding::set_reader(Arc::new(move |text: String| {
            let ai = ai.clone();
            Box::pin(async move {
                let ai = ai.upgrade().ok_or_else(|| anyhow::anyhow!("assistant gone"))?;
                if !ai.enabled() {
                    anyhow::bail!("no AI provider");
                }
                ai.read_home_description(&text).await
            })
        }));
    }
    {
        // Savings report: AI tips from a summary of the home's energy data (`savings.analyze`).
        let ai = Arc::downgrade(&ai);
        alfred::savings::analyze::set_analyst(Arc::new(move |system: String, prompt: String| {
            let ai = ai.clone();
            Box::pin(async move {
                let ai = ai.upgrade().ok_or_else(|| anyhow::anyhow!("assistant gone"))?;
                if !ai.enabled() {
                    anyhow::bail!("AI is not set up. Pick a provider in Settings → AI to get tips from your data.");
                }
                ai.json_reply(&system, &prompt).await
            })
        }));
    }
    let voice = alfred::voice::Voice::init(&hub, ai.clone(), cfg.http.port, &cfg.voice);
    if !safe {
        voice.engine.boot();
    }
    // After integrations + plugins: their matchers feed the shared watchers.
    let discovery = alfred::discovery::Discovery::new(hub.clone(), integrations.clone(), plugins.clone(), cfg.discovery.clone());
    if !safe {
        discovery.start();
    }
    let auth = Arc::new(alfred::auth::Auth::new(storage.clone()).with_setup_code_dir(&dir));
    // Access-log writer, retention, guest cleanup and the temporary-access timer.
    auth.start();
    let audit_auth = auth.clone();
    if auth.take_review_notice() {
        // Upgrade to roles kept members' lock / alarm / cover control (design decision Q2): ask the owner to review.
        let owner = auth.owner().map(|o| vec![o.id]);
        let (title, message) = (alfred::i18n::Msg::new("system.roles_review.title"), alfred::i18n::Msg::new("system.roles_review.message"));
        hub.notify_with(alfred::core::notifications::NewNotification {
            id: Some("user_roles_review".into()),
            title: title.en(),
            message: message.en(),
            source: "hub".into(),
            link: Some("#/settings/users".into()),
            audience: owner.map_or(alfred::core::notifications::Audience::Admins, alfred::core::notifications::Audience::Users),
            i18n: Some(alfred::i18n::fields(&[("title", &title), ("message", &message)])),
        });
    }
    let _all_clear = if safe { None } else { Some(alfred::all_clear::AllClear::start(hub.clone(), auth.clone())) };
    if let Some(code) = auth.onboarding_setup_code() {
        // Required to create the first admin from another machine (loopback needs none).
        tracing::warn!("no users yet: onboarding setup code is {code} (also: `sudo -u alfred alfred setup-code`)");
        eprintln!("\n  Alfred onboarding setup code: {code}\n  (enter it on the welcome screen; not needed from this machine; `sudo -u alfred alfred setup-code` prints it again)\n");
    }
    let remote = alfred::remote::Remote::new(hub.clone(), cfg.http.port);
    remote.start();
    remote.cloudflare.start();
    if first_boot {
        storage.set("core/initialized", &true)?;
    }

    let terminal = alfred::terminal::Terminal::new(
        storage.clone(),
        alfred::terminal::allowed(cfg.terminal, std::env::var_os(alfred::terminal::ENV).map(|v| v.to_string_lossy().into_owned()).as_deref()),
        &dir,
    );

    let state = AppState(Arc::new(App {
        hub: hub.clone(),
        engine,
        integrations: integrations.clone(),
        plugins: plugins.clone(),
        store: alfred::plugins::registry::Registry::new(plugins.clone()),
        ai,
        auth,
        remote: remote.clone(),
        cfg: cfg.clone(),
        discovery: discovery.clone(),
        flows: alfred::flows::FlowManager::new(integrations.clone(), plugins.clone()),
        terminal: terminal.clone(),
    }));
    let app = alfred::api::router(state);
    let listener = bind_patiently(&cfg.http.bind, cfg.http.port).await?;
    let addr = listener.local_addr()?;
    tracing::info!("listening on http://{addr}");
    // Cloudflare Tunnel origin (#54): loopback only; the one place CF-Connecting-IP is trusted.
    if cfg.http.tunnel_port != 0 {
        match tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, cfg.http.tunnel_port)).await {
            Ok(l) => {
                tracing::info!("tunnel origin on http://127.0.0.1:{}", cfg.http.tunnel_port);
                remote.cloudflare.set_origin_port(cfg.http.tunnel_port);
                let (app, stop) = (app.clone(), hub.shutdown_wait());
                tokio::spawn(async move {
                    if let Err(e) = alfred::remote::cloudflare::serve_origin(l, app, stop).await {
                        tracing::warn!("tunnel origin listener stopped: {e}");
                    }
                });
            }
            Err(e) => {
                tracing::warn!("tunnel origin port 127.0.0.1:{} unavailable ({e}); Cloudflare client addresses will not be trusted", cfg.http.tunnel_port)
            }
        }
    }
    {
        // Heartbeat touches the state and storage locks a stuck hub would block on.
        let h = hub.clone();
        alfred::keepalive::start(
            &dir,
            Arc::new(move || {
                let _ = h.states.len();
                let _ = h.storage.get::<bool>("core/initialized");
            }),
        );
        alfred::keepalive::ready();
    }
    alfred::core::reset::spawn_cleanup(hub.clone());

    hub.bus.fire(Event::new(EVENT_STARTED, json!({}), Context::new()));

    let mut sd = hub.shutdown_signal();
    let hub2 = hub.clone();
    let shutdown = async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate() => {}
            _ = sd.wait_for(|v| *v) => {}
        }
        tracing::info!("shutting down");
        alfred::keepalive::stopping();
        hub2.trigger_shutdown();
    };
    // Local HTTPS next to HTTP (secure-context features: microphone, location). Optional: a failure only logs.
    let https = if cfg.http.https_port != 0 {
        match start_https(&hub.config_dir, &cfg.http, app.clone(), hub.shutdown_wait()).await {
            Ok((a, server)) => {
                tracing::info!("listening on https://{a} (local CA)");
                Some(server)
            }
            Err(e) => {
                tracing::warn!("https disabled: {e:#}");
                None
            }
        }
    } else {
        None
    };
    // Graceful shutdown waits for every open response; a stuck long-lived body
    // (stream, slow client) must not stall restart/update/restore or the final
    // disk sync below, so in-flight requests get a bounded grace period. HTTP and
    // HTTPS stop on the same signal and share it, before anything is unloaded.
    // Own accept loop: header-read timeout and connection caps (see `alfred::serve`).
    let graceful = hub.shutdown_wait();
    let http = alfred::serve::serve(listener, app, graceful);
    let https = async move {
        if let Some(server) = https {
            server.await;
        }
    };
    serve_until(both_servers(http, https), shutdown, SHUTDOWN_GRACE).await?;
    // No shell outlives the hub (a restart replaces the process, so children would stay).
    terminal.shutdown().await;

    // Switch off heat sources heating turned on while every integration (MQTT,
    // Zigbee, …) is still up to carry the command; unloading comes after.
    if let Some(rt) = alfred::integrations::heating::runtime() {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), rt.release_heat()).await;
    }
    remote.stop();
    remote.cloudflare.stop();
    discovery.shutdown();
    plugins.shutdown().await;
    voice.engine.shutdown().await;
    integrations.shutdown();
    hub.snapshot_states();
    // The recorder's last batch takes a while on a slow SD card; the others get a moment.
    let (_, recorded) =
        tokio::join!(tokio::time::sleep(std::time::Duration::from_millis(300)), tokio::time::timeout(std::time::Duration::from_secs(10), recording),);
    if recorded.is_err() {
        tracing::warn!("the recorder is still writing: the last seconds of history may be missing");
    }
    // Buffered access-log entries, then history batches (they skip the disk sync).
    audit_auth.audit.flush();
    if let Err(e) = hub.storage.close() {
        tracing::warn!("closing the database failed: {e:#}");
    }
    // A clean stop is not a failed start.
    alfred::keepalive::started_ok();
    tracing::info!("bye");
    Ok(())
}

/// How long in-flight HTTP requests may keep running after shutdown starts.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Run `server` until `shutdown` resolves, then give it at most `grace` to
/// finish its in-flight requests before returning regardless.
async fn serve_until<S, D>(server: S, shutdown: D, grace: std::time::Duration) -> std::io::Result<()>
where
    S: std::future::Future<Output = std::io::Result<()>>,
    D: std::future::Future<Output = ()>,
{
    tokio::pin!(server);
    tokio::select! {
        r = &mut server => r,
        _ = shutdown => match tokio::time::timeout(grace, &mut server).await {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!("open connections still busy after {}s; shutting down anyway", grace.as_secs());
                Ok(())
            }
        },
    }
}

/// Run the main (HTTP) server next to a secondary one (HTTPS) as one future for
/// [`serve_until`]: an HTTP error ends it at once; otherwise it ends when both
/// have drained (the secondary logs its own errors).
async fn both_servers<S, T>(main: S, secondary: T) -> std::io::Result<()>
where
    S: std::future::Future<Output = std::io::Result<()>>,
    T: std::future::Future<Output = ()>,
{
    tokio::pin!(main, secondary);
    tokio::select! {
        r = &mut main => {
            r?;
            secondary.await;
            Ok(())
        }
        () = &mut secondary => main.await,
    }
}

/// Bind the local HTTPS listener; the returned server stops gracefully when
/// `shutdown` resolves (run it under [`serve_until`] with the HTTP server).
async fn start_https(
    config_dir: &std::path::Path,
    http: &alfred::config::HttpConfig,
    app: axum::Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<(SocketAddr, impl std::future::Future<Output = ()> + Send)> {
    let tls = alfred::tls::LocalTls::load_or_create(&config_dir.join("tls"), &http.https_hosts, http.https_port)?;
    tls.spawn_refresh();
    let tcp = bind(&http.bind, http.https_port).await?;
    let listener = alfred::tls::TlsListener::new(tcp, tls.server_config()?)?;
    let addr = axum::serve::Listener::local_addr(&listener)?;
    let server = async move {
        if let Err(e) = alfred::serve::serve(listener, app, shutdown).await {
            tracing::warn!("https server stopped: {e}");
        }
    };
    Ok((addr, server))
}

/// Open the database; while redb checks a file that was not closed cleanly, a page on the hub's
/// port says so (see [`alfred::starting`]).
fn open_storage(path: &std::path::Path, http: &alfred::config::HttpConfig) -> Result<Storage> {
    use alfred::starting::Starting;
    let (host, port) = (http.bind.clone(), http.port);
    let page: std::cell::OnceCell<Option<Starting>> = std::cell::OnceCell::new();
    let storage = Storage::open_with(path, move |p| {
        let page = page.get_or_init(|| {
            tracing::warn!("the database was not closed cleanly: checking all of it, this can take minutes");
            Starting::serve(&host, port).inspect_err(|e| tracing::warn!("no starting page: {e}")).ok()
        });
        if let Some(s) = page {
            s.progress(p);
        }
    })
    .context("opening database")?;
    Ok(storage)
}

/// [`bind`], waiting up to 30 s for a port that is still taken (by the starting page, or by the
/// process this one replaces): giving up would restart the hub, and check the database again.
async fn bind_patiently(host: &str, port: u16) -> Result<tokio::net::TcpListener> {
    let mut left = 60;
    loop {
        match bind(host, port).await {
            Err(e) if left > 0 && e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::AddrInUse) => {
                if left == 60 {
                    tracing::warn!("{e:#}: waiting for the port");
                }
                left -= 1;
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            r => return r,
        }
    }
}

/// Bind the HTTP listener. `0.0.0.0` (the default) tries dual-stack `[::]`
/// first so IPv6 clients (and `localhost` → ::1) work, falling back to IPv4.
async fn bind(host: &str, port: u16) -> Result<tokio::net::TcpListener> {
    if host == "0.0.0.0" {
        if let Ok(l) = tokio::net::TcpListener::bind(SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port))).await {
            return Ok(l);
        }
    }
    let addr: SocketAddr = format!("{host}:{port}").parse().or_else(|_| format!("[{host}]:{port}").parse()).context("invalid http.bind/port")?;
    tokio::net::TcpListener::bind(addr).await.with_context(|| format!("binding {addr}"))
}

#[cfg(unix)]
async fn terminate() {
    if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        s.recv().await;
    }
}

#[cfg(not(unix))]
async fn terminate() {
    std::future::pending::<()>().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn shutdown_does_not_wait_forever_for_open_streams() {
        let start = tokio::time::Instant::now();
        // A server whose graceful shutdown never finishes (an endless response body).
        let server = std::future::pending::<std::io::Result<()>>();
        let shutdown = tokio::time::sleep(Duration::from_secs(1));
        serve_until(server, shutdown, Duration::from_secs(5)).await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(6));
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_returns_as_soon_as_server_drains() {
        let start = tokio::time::Instant::now();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = async move {
            let _ = rx.await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(())
        };
        let shutdown = async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = tx.send(());
        };
        serve_until(server, shutdown, Duration::from_secs(5)).await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_millis(1200));
    }

    /// A server that drains `drain` after `stop` fires (never, if `None`).
    fn fake_server(stop: tokio::sync::watch::Receiver<bool>, drain: Option<Duration>) -> impl std::future::Future<Output = std::io::Result<()>> {
        let mut stop = stop;
        async move {
            let _ = stop.wait_for(|v| *v).await;
            match drain {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending::<()>().await,
            }
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn both_servers_share_the_shutdown_grace() {
        // HTTPS drains after HTTP: shutdown waits for both, within the grace.
        let start = tokio::time::Instant::now();
        let (tx, rx) = tokio::sync::watch::channel(false);
        let http = fake_server(rx.clone(), Some(Duration::from_millis(100)));
        let https = fake_server(rx, Some(Duration::from_secs(2)));
        let shutdown = async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            tx.send_replace(true);
        };
        serve_until(both_servers(http, async move { https.await.unwrap() }), shutdown, Duration::from_secs(5)).await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(3));

        // A stuck HTTPS stream cannot hold shutdown past the grace.
        let start = tokio::time::Instant::now();
        let (tx, rx) = tokio::sync::watch::channel(false);
        let http = fake_server(rx.clone(), Some(Duration::ZERO));
        let https = fake_server(rx, None);
        let shutdown = async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            tx.send_replace(true);
        };
        serve_until(both_servers(http, async move { https.await.unwrap() }), shutdown, Duration::from_secs(5)).await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(6));
    }

    #[tokio::test(start_paused = true)]
    async fn http_error_ends_both_servers_at_once() {
        let http = async { Err::<(), _>(std::io::Error::other("bind lost")) };
        let r = both_servers(http, std::future::pending::<()>()).await;
        assert!(r.is_err());
        // HTTPS ending early (it logs its own error) leaves HTTP serving until it stops.
        let start = tokio::time::Instant::now();
        let http = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            Ok(())
        };
        both_servers(http, async {}).await.unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(2));
    }
}
