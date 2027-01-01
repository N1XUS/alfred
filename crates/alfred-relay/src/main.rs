use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use alfred_relay::{Relay, RelayConfig};
use clap::Parser;

/// Alfred relay: remote access for Alfred hubs without port forwarding.
#[derive(Parser, Debug)]
#[command(name = "alfred-relay", version, about)]
struct Args {
    /// Address to listen on.
    #[arg(long, env = "ALFRED_RELAY_LISTEN", default_value = "0.0.0.0:8443")]
    listen: SocketAddr,
    /// Public base URL of this relay (used for X-Forwarded-Proto and the status page).
    #[arg(long, env = "ALFRED_RELAY_PUBLIC_URL", default_value = "http://localhost:8443")]
    public_url: String,
    /// Directory for persistent state (claimed hub ids).
    #[arg(long, env = "ALFRED_RELAY_DATA_DIR", default_value = "./relay-data")]
    data_dir: PathBuf,
    /// Subdomain routing: https://<hub_id>.<domain>/ (needs wildcard DNS + cert). Gives
    /// every hub its own browser origin; required for multi-tenant relays.
    #[arg(long, env = "ALFRED_RELAY_DOMAIN")]
    domain: Option<String>,
    /// Allow several hubs under /h/<hub_id>/ on the relay's single origin. Those hubs can
    /// read each other's login tokens: only for relays whose hub owners all trust each
    /// other. Without it (and without --domain) the relay serves a single hub.
    #[arg(long, alias = "multi-tenant-path-mode", env = "ALFRED_RELAY_ALLOW_PATH_MODE")]
    allow_path_mode: bool,
    /// Reverse proxy IPs (e.g. Caddy on 127.0.0.1) whose X-Forwarded-For is trusted.
    #[arg(long = "trusted-proxy", env = "ALFRED_RELAY_TRUSTED_PROXIES", value_delimiter = ',')]
    trusted_proxies: Vec<IpAddr>,
    /// Require this token (X-Alfred-Registration-Token) to claim a new hub id.
    #[arg(long, env = "ALFRED_RELAY_REGISTRATION_TOKEN")]
    registration_token: Option<String>,
    /// Max number of registered hub ids.
    #[arg(long, env = "ALFRED_RELAY_MAX_HUBS", default_value_t = 10_000)]
    max_hubs: usize,
    /// Max new hub-id registrations per client IP (IPv6: per /64) per hour.
    #[arg(long, env = "ALFRED_RELAY_REGISTRATIONS_PER_HOUR", default_value_t = 10)]
    registrations_per_hour: u32,
    /// Max request body forwarded to a hub (bytes, at most 16 MiB).
    #[arg(long, env = "ALFRED_RELAY_MAX_BODY", default_value_t = alfred_relay::DEFAULT_MAX_BODY)]
    max_body: usize,
    /// Seconds for a whole request body to arrive (else 408). Raise it along with --max-body
    /// when clients upload over slow lines.
    #[arg(long, env = "ALFRED_RELAY_BODY_TIMEOUT", default_value_t = alfred_relay::DEFAULT_BODY_TIMEOUT.as_secs())]
    body_timeout: u64,
    /// Max concurrent requests + websockets per client IP (IPv6: per /64).
    #[arg(long, env = "ALFRED_RELAY_MAX_STREAMS_PER_IP", default_value_t = 32)]
    max_streams_per_ip: usize,
    /// Global budget for buffered request bodies in flight (bytes). One hub and one client
    /// address can each hold a quarter of it.
    #[arg(long, env = "ALFRED_RELAY_INFLIGHT_BUDGET", default_value_t = 256 * 1024 * 1024)]
    inflight_budget: usize,
    /// TLS certificate chain (PEM). Requires the `tls` cargo feature.
    #[arg(long, env = "ALFRED_RELAY_TLS_CERT", requires = "tls_key")]
    tls_cert: Option<PathBuf>,
    /// TLS private key (PEM). Requires the `tls` cargo feature.
    #[arg(long, env = "ALFRED_RELAY_TLS_KEY", requires = "tls_cert")]
    tls_key: Option<PathBuf>,
    /// Max concurrent HTTP requests per hub.
    #[arg(long, env = "ALFRED_RELAY_MAX_CONCURRENT", default_value_t = 64)]
    max_concurrent: usize,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "alfred_relay=info,alfred_tunnel=info".into()))
        .init();
    let args = Args::parse();

    let mut cfg = RelayConfig::new(args.public_url, args.data_dir);
    cfg.domain = args.domain.map(|d| d.trim_end_matches('.').to_ascii_lowercase());
    cfg.max_concurrent_requests = args.max_concurrent;
    cfg.allow_path_mode = args.allow_path_mode;
    cfg.trusted_proxies = args.trusted_proxies.iter().map(|ip| ip.to_canonical()).collect();
    cfg.registration_token = args.registration_token.filter(|t| !t.is_empty());
    cfg.max_hubs = args.max_hubs;
    cfg.registrations_per_ip_per_hour = args.registrations_per_hour;
    cfg.max_body = args.max_body.min(alfred_tunnel::proto::MAX_BODY);
    cfg.body_timeout = std::time::Duration::from_secs(args.body_timeout.max(1));
    cfg.max_streams_per_ip = args.max_streams_per_ip.max(1);
    cfg.inflight_body_budget = args.inflight_budget.max(cfg.max_body);
    if cfg.domain.is_none() && !cfg.allow_path_mode {
        tracing::warn!("no --domain: single-tenant path mode, only one hub can register");
    } else if cfg.allow_path_mode {
        tracing::warn!("--allow-path-mode: hubs under /h/<id>/ share one browser origin and can read each other's tokens");
    }
    let relay = Relay::new(cfg)?;
    tracing::info!(
        listen = %args.listen,
        public_url = %relay.config().public_url,
        domain = ?relay.config().domain,
        "alfred-relay starting"
    );

    let server_relay = relay.clone();
    let server = async {
        match (args.tls_cert, args.tls_key) {
            (Some(cert), Some(key)) => serve_tls(args.listen, server_relay, cert, key).await,
            _ => {
                let listener = tokio::net::TcpListener::bind(args.listen).await?;
                alfred_relay::serve(listener, server_relay).await?;
                Ok(())
            }
        }
    };
    let r = tokio::select! {
        r = server => r,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("shutting down");
            Ok(())
        }
    };
    if let Err(e) = relay.flush().await {
        tracing::error!(error = %e, "cannot persist hub store");
    }
    r
}

#[cfg(feature = "tls")]
async fn serve_tls(addr: SocketAddr, relay: std::sync::Arc<Relay>, cert: PathBuf, key: PathBuf) -> anyhow::Result<()> {
    // ring is already in the tree via the tunnel crate (pure Rust/asm, cross-compiles to
    // ARM); deliberately not pulling aws-lc. ring lacks PQ key exchange, hence deprecated.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key).await?;
    let mut server = axum_server::bind_rustls(addr, tls);
    server.http_builder().http1().timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(relay.config().header_timeout);
    server.serve(alfred_relay::router(relay).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}

#[cfg(not(feature = "tls"))]
async fn serve_tls(_addr: SocketAddr, _relay: std::sync::Arc<Relay>, _cert: PathBuf, _key: PathBuf) -> anyhow::Result<()> {
    anyhow::bail!("--tls-cert/--tls-key require building with `--features tls`; or terminate TLS in a reverse proxy")
}
