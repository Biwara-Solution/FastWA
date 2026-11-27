use fastwa_core::port::Redacted;
use fastwa_server::hardening;
use rustix::process::{DumpableBehavior, Resource, Rlimit, dumpable_behavior, getrlimit};
use zeroize::Zeroize;

#[test]
fn core_dumps_are_off_and_the_process_is_not_dumpable() {
    hardening::apply().unwrap();
    assert_eq!(
        getrlimit(Resource::Core),
        Rlimit {
            current: Some(0),
            maximum: Some(0)
        }
    );
    assert_eq!(dumpable_behavior().unwrap(), DumpableBehavior::NotDumpable);
}

#[test]
fn a_secret_wipes_its_text_when_told_to() {
    let mut secret = Redacted::new("5f1c0ab7d9e24c6e".to_owned());
    secret.zeroize();
    assert_eq!(secret.expose(), "");
}

#[test]
fn a_secret_read_from_json_stays_redacted_in_debug_output() {
    let secret: Redacted = serde_json::from_str("\"5f1c0ab7d9e24c6e\"").unwrap();
    assert_eq!(secret.expose(), "5f1c0ab7d9e24c6e");
    assert!(!format!("{secret:?}").contains("5f1c"));
}
