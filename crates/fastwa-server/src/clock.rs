use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use fastwa_core::port::{Clock, UnixMillis};

pub struct SystemClock;

#[async_trait]
impl Clock for SystemClock {
    fn now_millis(&self) -> UnixMillis {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                UnixMillis::try_from(elapsed.as_millis()).unwrap_or(UnixMillis::MAX)
            })
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}
