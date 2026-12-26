//! One HTTP client for the app's own traffic (the updater, the voice model
//! download, Gemini transcription), built the first time something asks.
//!
//! Building a client is not free: it reads the Windows certificate store
//! and sets up rustls. Each caller used to build its own, the updater once
//! per check. Now there is one, it keeps its connections, and a launch that
//! never goes online never builds it.
//!
//! What a caller needs beyond this (a total timeout, a header) goes on the
//! request: `client().get(url).timeout(..)`.

use std::sync::OnceLock;
use std::time::Duration;

/// A dead route fails in this long instead of the OS's minutes.
const CONNECT: Duration = Duration::from_secs(10);

/// The shared client. Cloning is a reference count.
pub fn client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            // rustls with the Windows certificate store beside its own
            // roots, and the system proxy (both from the crate's features,
            // Decision D-19): the same choices as the model client's
            // (llm/client.rs).
            reqwest::Client::builder()
                .use_rustls_tls()
                .user_agent(concat!("Aevaleron/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(CONNECT)
                .tcp_keepalive(Duration::from_secs(30))
                .build()
                .unwrap_or_default()
        })
        .clone()
}
