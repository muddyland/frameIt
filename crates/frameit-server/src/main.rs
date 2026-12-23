//! `frameit-server [serve]`, `frameit-server version`, `frameit-server healthcheck`.
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

use frameit_server::workers::Workers;
use frameit_server::{app_state, config, healthcheck, hub, router, version};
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
        _ => {
            eprintln!("usage: frameit-server [serve | version | healthcheck]");
            ExitCode::from(2)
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
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cannot start the runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async move {
        let state = match app_state(config).await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("cannot open the database: {e}");
                return ExitCode::FAILURE;
            }
        };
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
