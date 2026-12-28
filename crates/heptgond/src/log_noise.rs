//! Drops messages of the OPC UA library that report nothing wrong.
//!
//! A client without a certificate (security mode `None`) makes `async-opcua` look for one at every
//! connect and log what it did not find as an error. A certificate that is configured is checked
//! before the client is built, so these never say more than that there is none.

use std::fmt::Debug;

use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// The module that logs, and how its message starts.
const NOISE: [(&str, &str); 3] = [
    (
        "opcua_core::comms::secure_channel",
        "Failed to load application certificate and/or private key",
    ),
    (
        "opcua_client::session::client",
        "Failed to ensure application instance certificate key pair",
    ),
    (
        "opcua_client::config",
        "Endpoint config contains no endpoints",
    ),
];

pub(crate) struct LibraryNoise;

#[derive(Default)]
struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl<S: Subscriber> Layer<S> for LibraryNoise {
    fn event_enabled(&self, event: &Event<'_>, _: Context<'_, S>) -> bool {
        let target = event.metadata().target();
        if !NOISE.iter().any(|(module, _)| *module == target) {
            return true;
        }
        let mut message = Message::default();
        event.record(&mut message);
        !NOISE
            .iter()
            .any(|(module, start)| *module == target && message.0.starts_with(start))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    struct Seen(Arc<Mutex<Vec<String>>>);

    impl<S: Subscriber> Layer<S> for Seen {
        fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
            let mut message = Message::default();
            event.record(&mut message);
            self.0.lock().unwrap().push(message.0);
        }
    }

    #[test]
    fn only_the_known_messages_of_their_module_are_dropped() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::registry()
            .with(Seen(seen.clone()))
            .with(LibraryNoise);
        tracing::subscriber::with_default(subscriber, || {
            tracing::error!(
                target: "opcua_core::comms::secure_channel",
                "Failed to load application certificate and/or private key: {}",
                "none"
            );
            tracing::warn!(target: "opcua_client::config", "Endpoint config contains no endpoints");
            tracing::error!(target: "opcua_core::comms::secure_channel", "decryption failed");
            tracing::warn!(target: "heptgond", "Endpoint config contains no endpoints");
        });
        assert_eq!(
            *seen.lock().unwrap(),
            ["decryption failed", "Endpoint config contains no endpoints"]
        );
    }
}
