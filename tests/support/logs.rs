#![allow(clippy::missing_panics_doc)]

use std::sync::Once;

pub fn see_every_callsite() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        tracing::subscriber::set_global_default(tracing_subscriber::registry())
            .expect("no test sets a global subscriber");
    });
}
