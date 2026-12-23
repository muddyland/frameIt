//! Starts and stops the background tasks.

use tokio::task::JoinHandle;

use crate::state::AppState;
use crate::{downloader, maintenance};

pub struct Workers {
    state: AppState,
    tasks: Vec<JoinHandle<()>>,
}

impl Workers {
    /// Starts nothing with `FRAMEIT_DISABLE_WORKERS`.
    pub fn start(state: &AppState) -> Self {
        let mut tasks = Vec::new();
        if !state.config.disable_workers {
            if state.downloads.available() {
                let opts = downloader::Options::default();
                tasks.push(tokio::spawn(downloader::run(state.clone(), opts)));
            } else {
                tracing::warn!(
                    "{} not found: trailers won't be cached and play from YouTube",
                    state.config.ytdlp_bin.display()
                );
            }
            tasks.push(tokio::spawn(maintenance::run(state.clone())));
        }
        Self {
            state: state.clone(),
            tasks,
        }
    }

    /// Stops them, yt-dlp included, and gives an interrupted download back so
    /// the next start picks it up at once. Call it before closing the database.
    pub async fn stop(self) {
        for task in &self.tasks {
            task.abort();
        }
        for task in self.tasks {
            // Err: it was aborted, as asked.
            let _ = task.await;
        }
        // Read only now: until the abort, the worker could still finish one
        // download and start the next.
        if let Some(id) = self.state.downloads.current()
            && let Err(e) = downloader::release(&self.state, &id).await
        {
            tracing::warn!("[video-cache] could not release {id}: {e}");
        }
    }
}
