//! Shared application state.

use std::sync::Arc;

use tokio::sync::{Mutex, Semaphore};

use crate::assets::AssetSource;
use crate::config::Config;
use crate::db::{DB_FILE, Db};
use crate::downloader::Downloads;
use crate::events::EventBus;
use crate::hub::{AgentHub, HubOptions};
use crate::oidc::Oidc;
use crate::releases::Releases;
use crate::session::Keys;
use crate::throttle::LoginThrottle;

/// How many password hashes may run at once. argon2id with the defaults
/// takes 19 MiB and tens of milliseconds per hash; without a cap, a burst of
/// login attempts could tie up every core and a lot of memory.
pub const HASH_SLOTS: usize = 4;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
    pub db: Db,
    pub config: Config,
    pub keys: Keys,
    pub throttle: LoginThrottle,
    /// Enroll attempts, apart from logins: failed enrolls must not lock an
    /// admin out.
    pub enroll_throttle: LoginThrottle,
    pub oidc: Oidc,
    /// Arc so a request can hand its permit to a `spawn_blocking` task and
    /// keep the slot for as long as the hash runs (see `auth.rs`).
    pub hash_slots: Arc<Semaphore>,
    pub assets: Arc<dyn AssetSource>,
    pub events: EventBus,
    pub hub: AgentHub,
    pub releases: Releases,
    pub downloads: Downloads,
    /// Held while a now-playing update is stored (see `now_playing.rs`).
    pub now_playing: Arc<Mutex<()>>,
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    /// Opens the database in `config.data_dir` (running migrations) and
    /// builds the state.
    pub async fn new(config: Config, assets: Arc<dyn AssetSource>) -> Result<Self, sqlx::Error> {
        Self::with_hub_options(config, assets, HubOptions::default()).await
    }

    /// [`Self::new`] with other agent timings, for tests.
    pub async fn with_hub_options(
        config: Config,
        assets: Arc<dyn AssetSource>,
        hub: HubOptions,
    ) -> Result<Self, sqlx::Error> {
        let db = Db::open(&config.data_dir.join(DB_FILE)).await?;
        let keys = Keys::new(&config.secret_key);
        let events = EventBus::default();
        let hub = AgentHub::new(hub, events.clone());
        let releases = Releases::load(&config.agent_bin_dir);
        let downloads = Downloads::new(&config.ytdlp_bin);
        let oidc = Oidc::new(config.extra_ca.as_deref());
        Ok(Self(Arc::new(Inner {
            db,
            config,
            keys,
            throttle: LoginThrottle::default(),
            enroll_throttle: LoginThrottle::default(),
            oidc,
            hash_slots: Arc::new(Semaphore::new(HASH_SLOTS)),
            assets,
            events,
            hub,
            releases,
            downloads,
            now_playing: Arc::default(),
        })))
    }
}
