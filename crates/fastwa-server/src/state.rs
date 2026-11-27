use std::sync::Arc;

use fastwa_store::Store;

use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub store: Arc<Store>,
}

impl AppState {
    #[must_use]
    pub fn new(config: Config, store: Arc<Store>) -> Self {
        Self {
            config: Arc::new(config),
            store,
        }
    }
}
