use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::domain::{ChatId, SessionName};
use crate::port::PresenceState;

pub const CHATS_PER_SESSION: usize = 1000;

type Chats = VecDeque<(ChatId, Option<PresenceState>)>;

pub struct PresenceBook {
    watched: Mutex<HashMap<SessionName, Chats>>,
    cap: usize,
}

impl Default for PresenceBook {
    fn default() -> Self {
        Self::with_cap(CHATS_PER_SESSION)
    }
}

impl PresenceBook {
    #[must_use]
    pub fn with_cap(cap: usize) -> Self {
        Self {
            watched: Mutex::default(),
            cap,
        }
    }

    fn locked(&self) -> MutexGuard<'_, HashMap<SessionName, Chats>> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn watch(&self, session: &SessionName, chat: &ChatId) {
        let mut watched = self.locked();
        let chats = watched.entry(session.clone()).or_default();
        let last = chats
            .iter()
            .position(|(watched, _)| watched == chat)
            .and_then(|index| chats.remove(index))
            .and_then(|(_, last)| last);
        chats.push_back((chat.clone(), last));
        if chats.len() > self.cap {
            chats.pop_front();
        }
    }

    pub fn record(&self, session: &SessionName, chat: &ChatId, state: PresenceState) {
        if let Some(entry) = self
            .locked()
            .get_mut(session)
            .and_then(|chats| chats.iter_mut().find(|(watched, _)| watched == chat))
        {
            entry.1 = Some(state);
        }
    }

    pub fn forget(&self, session: &SessionName) {
        self.locked().remove(session);
    }

    #[must_use]
    pub fn known(&self, session: &SessionName) -> Vec<(ChatId, PresenceState)> {
        self.locked()
            .get(session)
            .map(|chats| {
                chats
                    .iter()
                    .filter_map(|(chat, last)| last.map(|last| (chat.clone(), last)))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[must_use]
    pub fn is_watched(&self, session: &SessionName, chat: &ChatId) -> bool {
        self.locked()
            .get(session)
            .is_some_and(|chats| chats.iter().any(|(watched, _)| watched == chat))
    }

    #[must_use]
    pub fn last(&self, session: &SessionName, chat: &ChatId) -> Option<PresenceState> {
        self.locked()
            .get(session)
            .and_then(|chats| chats.iter().find(|(watched, _)| watched == chat))
            .and_then(|(_, last)| *last)
    }
}
