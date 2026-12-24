//! `frameit-server [serve]`, `version`, `healthcheck`, `import-legacy --dry-run`.
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use frameit_server::startup_lock::StartupLock;
use frameit_server::workers::Workers;
use frameit_server::{app_state, config, healthcheck, hub, legacy_import, router, time, version};
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["serve"] => serve(),
        ["version"] => {
            println!("{}", version());
            ExitCode::SUCCESS
        }
        ["healthcheck"] => {
            let result = config::bind_addr().and_then(|bind| {
                healthcheck::check(healthcheck::target(bind), Duration::from_secs(4))
            });
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("unhealthy: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        ["import-legacy", "--dry-run"] => import_dry_run(),
        _ => {
            eprintln!(
                "usage: frameit-server [serve | version | healthcheck | import-legacy --dry-run]"
            );
            ExitCode::from(2)
        }
    }
}

/// The import itself has no command: `serve` does it on its first start.
fn import_dry_run() -> ExitCode {
    let text = tokio::runtime::Runtime::new()
        .map_err(|e| format!("cannot start the runtime: {e}"))
        .and_then(|runtime| {
            runtime
                .block_on(legacy_import::dry_run(&config::data_dir(), time::now()))
                .map_err(|e| e.to_string())
        });
    match text {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    // Exit code 2 for configuration problems, so an orchestrator (or a
    // human) can tell "fix the environment" from a crash.
    let config = match config::Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("configuration error: {e}");
            return ExitCode::from(2);
        }
    };
    let bind = config.bind;
    let startup_lock = match StartupLock::take(&config.data_dir) {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("cannot lock {}: {e}", config.data_dir.display());
            return ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        // Before anything creates a v2 database.
        match legacy_import::run(&startup_lock, time::now()).await {
            Ok(None) => {}
            Ok(Some(report)) => {
                for (what, n) in &report.counts {
                    tracing::info!("[import] from FrameIT v1: {n} {what}");
                }
                for w in &report.warnings {
                    tracing::warn!("[import] {w}");
                }
            }
            Err(e) => {
                tracing::error!("cannot import the FrameIT v1 database, which is unchanged: {e}");
                return ExitCode::FAILURE;
            }
        }
        let state = match app_state(config).await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("cannot open the database: {e}");
                return ExitCode::FAILURE;
            }
        };
        // The database is there and migrated: the next server can start.
        drop(startup_lock);
        let listener = match tokio::net::TcpListener::bind(bind).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!("cannot listen on {bind}: {e}");
                return ExitCode::FAILURE;
            }
        };
        tracing::info!("frameit-server {} listening on {bind}", version());
        let db = state.db.clone();
        let agents = state.hub.clone();
        let events = state.events.clone();
        let workers = Workers::start(&state);
        // ConnectInfo: the TCP peer, which client_ip falls back to.
        let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
        let stopping = async move {
            hub::shutdown_on(shutdown_signal(), agents).await;
            // The kiosks' event streams never end by themselves.
            events.close_all();
            // Before the open connections drain, not after: a kiosk streaming a
            // video can hold that up until the container is killed, and a
            // download would then stay claimed for two hours.
            workers.stop().await;
        };
        let result = axum::serve(listener, app)
            .with_graceful_shutdown(stopping)
            .await;
        // Checkpoints the WAL so the database file is complete on its own.
        db.close().await;
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                tracing::error!("server error: {e}");
                ExitCode::FAILURE
            }
        }
    })
}

/// SIGTERM (`docker stop`) or Ctrl-C: stop accepting, finish in-flight requests.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
    tracing::info!("shutting down");
}
