//! `frameit-agent enroll | run | version`. See the crate README and Contract 1
//! in dev-projects/frameit#1.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use frameit_agent::config::{self, Config, Paths, State};
use frameit_agent::conn::{Agent, Options};
use frameit_agent::exec::Exec;
use frameit_agent::methods::{self, Ctx, Host};
use frameit_agent::{http_client, tls, version};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "frameit-agent",
    about = "FrameIT Pi agent",
    disable_version_flag = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Directory holding config.toml.
    #[arg(long, global = true, value_name = "DIR", default_value = config::DEFAULT_CONFIG_DIR)]
    config_dir: PathBuf,
    /// Directory holding state.json and kiosk-url.
    #[arg(long, global = true, value_name = "DIR", default_value = config::DEFAULT_STATE_DIR)]
    state_dir: PathBuf,
}

#[derive(Subcommand)]
enum Command {
    /// Trade a one-time enrollment token for this frame's credential.
    Enroll {
        /// The FrameIT server, e.g. https://frames.example
        #[arg(long, value_name = "URL")]
        server: String,
        /// The enrollment token from the admin UI (64 hex characters).
        #[arg(long, value_name = "TOKEN")]
        token: String,
    },
    /// Connect to the server and answer its requests (the systemd service).
    Run,
    /// Print the agent version.
    Version,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let paths = Paths::new(cli.config_dir, cli.state_dir);
    match cli.command {
        Command::Version => {
            println!("{}", version::version());
            ExitCode::SUCCESS
        }
        Command::Enroll { server, token } => {
            init_logging();
            block_on(enroll(paths, server, token))
        }
        Command::Run => {
            init_logging();
            block_on(run(paths))
        }
    }
}

/// Logs to stderr (journald). Deliberately not bridged from the `log` crate:
/// tungstenite logs the handshake request, Authorization header included, at
/// trace level, and a `RUST_LOG=trace` must never put the secret in the journal.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_writer(std::io::stderr)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
}

fn block_on(f: impl std::future::Future<Output = Result<(), String>>) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(f) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            eprintln!("frameit-agent: {e}");
            ExitCode::FAILURE
        }
    }
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    tls::client_config(tls::extra_ca_from_env().as_deref())
}

async fn enroll(paths: Paths, server: String, token: String) -> Result<(), String> {
    let tls = tls_config()?;
    let http = http_client(&tls)?;
    let state =
        frameit_agent::enroll::enroll(&http, &paths, &server, &token, methods::system::hostname())
            .await
            .map_err(|e| e.to_string())?;
    println!(
        "enrolled as frame {} (agent {})",
        state.frame_id, state.agent_id
    );
    Ok(())
}

async fn run(paths: Paths) -> Result<(), String> {
    let config = Config::load(&paths.config_file())?;
    let state = State::load(&paths.state_file()).map_err(|e| {
        format!("not enrolled ({e}); run `frameit-agent enroll --server URL --token T`")
    })?;
    let server = state.server()?;
    if let Some(configured) = config.server_url.as_deref()
        && config::parse_server_url(configured).ok().as_ref() != Some(&server)
    {
        tracing::warn!(configured, enrolled = %server, "config.toml names another server than the enrolled one; using the enrolled one");
    }
    let tls = tls_config()?;
    let http = http_client(&tls)?;
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the agent binary: {e}"))?;
    let kiosk_user = config
        .kiosk_user
        .clone()
        .unwrap_or_else(methods::current_user);
    let ctx = Arc::new(Ctx::new(
        Exec::system(),
        Host::system(),
        kiosk_user,
        http,
        server,
        exe,
    ));
    tracing::info!(version = %version::version(), frame_id = state.frame_id, "frameit-agent starting");
    Agent::new(ctx, paths, tls, Options::default()).run().await
}
