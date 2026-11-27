use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::domain::{ChatId, SessionName};
use crate::port::PresenceState;

type Watched = HashMap<(SessionName, ChatId), Option<PresenceState>>;

#[derive(Default)]
pub struct PresenceBook {
    watched: Mutex<Watched>,
}

impl PresenceBook {
    fn locked(&self) -> MutexGuard<'_, Watched> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn watch(&self, session: &SessionName, chat: &ChatId) {
        self.locked()
            .entry((session.clone(), chat.clone()))
            .or_default();
    }

    pub fn record(&self, session: &SessionName, chat: &ChatId, state: PresenceState) {
        if let Some(last) = self.locked().get_mut(&(session.clone(), chat.clone())) {
            *last = Some(state);
        }
    }

    pub fn forget(&self, session: &SessionName) {
        self.locked().retain(|(owner, _), _| owner != session);
    }

    #[must_use]
    pub fn is_watched(&self, session: &SessionName, chat: &ChatId) -> bool {
        self.locked().contains_key(&(session.clone(), chat.clone()))
    }

    #[must_use]
    pub fn last(&self, session: &SessionName, chat: &ChatId) -> Option<PresenceState> {
        self.locked()
            .get(&(session.clone(), chat.clone()))
            .copied()
            .flatten()
    }
}
