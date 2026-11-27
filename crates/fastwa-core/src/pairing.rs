use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::domain::SessionName;
use crate::port::{Redacted, UnixMillis};

pub const QR_LIFETIME: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct QrSlots {
    latest: Mutex<HashMap<SessionName, (Redacted, UnixMillis)>>,
}

impl QrSlots {
    pub fn put(&self, session: &SessionName, qr: Redacted, now: UnixMillis) {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session.clone(), (qr, now));
    }

    #[must_use]
    pub fn current(&self, session: &SessionName, now: UnixMillis) -> Option<Redacted> {
        let latest = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        let (qr, issued_at) = latest.get(session)?;
        let lifetime = u64::try_from(QR_LIFETIME.as_millis()).unwrap_or(u64::MAX);
        (now.saturating_sub(*issued_at) < lifetime).then(|| qr.clone())
    }

    pub fn clear(&self, session: &SessionName) {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session);
    }
}
