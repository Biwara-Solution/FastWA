use fastwa_core::domain::{ChatId, SessionName};
use fastwa_core::port::PresenceState;
use fastwa_core::presence::PresenceBook;

fn session(text: &str) -> SessionName {
    SessionName::try_from(text).unwrap()
}

fn chat(number: u32) -> ChatId {
    ChatId::try_from(format!("6280000{number:05}@c.us")).unwrap()
}

#[test]
fn the_oldest_chat_of_a_session_is_evicted_at_the_cap() {
    let book = PresenceBook::with_cap(3);
    let alpha = session("alpha");
    for number in 1..=4 {
        book.watch(&alpha, &chat(number));
    }
    assert!(!book.is_watched(&alpha, &chat(1)));
    for number in 2..=4 {
        assert!(book.is_watched(&alpha, &chat(number)));
    }
}

#[test]
fn watching_a_chat_again_makes_it_the_newest() {
    let book = PresenceBook::with_cap(3);
    let alpha = session("alpha");
    for number in 1..=3 {
        book.watch(&alpha, &chat(number));
    }
    book.record(&alpha, &chat(1), PresenceState::Typing);
    book.watch(&alpha, &chat(1));
    book.watch(&alpha, &chat(4));
    assert!(book.is_watched(&alpha, &chat(1)));
    assert_eq!(book.last(&alpha, &chat(1)), Some(PresenceState::Typing));
    assert!(!book.is_watched(&alpha, &chat(2)));
    assert!(book.is_watched(&alpha, &chat(3)));
    assert!(book.is_watched(&alpha, &chat(4)));
}

#[test]
fn the_cap_is_per_session_and_forget_clears_one_session() {
    let book = PresenceBook::with_cap(2);
    let (alpha, beta) = (session("alpha"), session("beta"));
    for number in 1..=2 {
        book.watch(&alpha, &chat(number));
        book.watch(&beta, &chat(number));
    }
    assert!(book.is_watched(&alpha, &chat(1)));
    assert!(book.is_watched(&beta, &chat(1)));
    book.forget(&alpha);
    assert!(!book.is_watched(&alpha, &chat(1)));
    assert!(book.is_watched(&beta, &chat(2)));
    assert_eq!(book.last(&beta, &chat(2)), None);
}

#[test]
fn a_record_for_a_chat_nobody_watches_is_dropped() {
    let book = PresenceBook::default();
    let alpha = session("alpha");
    book.record(&alpha, &chat(1), PresenceState::Online);
    assert!(!book.is_watched(&alpha, &chat(1)));
    assert_eq!(book.last(&alpha, &chat(1)), None);
}
