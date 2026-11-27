use std::sync::Arc;

use fastwa_store::Store;

use crate::auth::AuthState;
use crate::config::Config;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub store: Arc<Store>,
    pub auth: Arc<AuthState>,
}

impl AppState {
    pub async fn new(config: Config, store: Arc<Store>) -> Result<Self, fastwa_store::Error> {
        store.bootstrap_admin_key(&config.admin_key).await?;
        let auth = Arc::new(AuthState::new(config.rate_per_second, config.rate_burst));
        Ok(Self {
            config: Arc::new(config),
            store,
            auth,
        })
    }
}
