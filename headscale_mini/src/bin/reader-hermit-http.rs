//! Production Hermit guest: the private Reader PWA over one HTTP listener.
//! Debian's Tailscale Serve can terminate browser HTTPS outside this VM.

#[path = "../browser_http.rs"]
mod browser_http;
#[path = "../raw.rs"]
mod raw;
#[path = "../slots.rs"]
mod slots;
#[path = "../state.rs"]
mod state;

use anyhow::{Context, Result, ensure};
use state::{Config, Registry};
use std::{
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
};

struct HttpApp {
    registry: Mutex<Registry>,
}

impl browser_http::RegistryAccess for HttpApp {
    fn registry(&self) -> &Mutex<Registry> {
        &self.registry
    }
}

fn read_manifest_pin() -> Result<String> {
    let mut args = std::env::args().skip(1);
    let pin = args
        .next()
        .context("manifest SHA-256 argument is required")?;
    ensure!(
        args.next().is_none()
            && pin.len() == 64
            && pin.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "expected one 64-character snapshot manifest SHA-256"
    );
    Ok(pin.to_ascii_lowercase())
}

#[cfg(target_os = "hermit")]
fn main() -> Result<()> {
    let pin = read_manifest_pin()?;
    let state_root = Path::new("/state");
    let reader = state_root.join("reader");
    raw::attach("/state/reader.slots", false).context("attach private durable state")?;

    let snapshot = Arc::new(
        reader_hub::catalog::load(Path::new("/root"), &pin, true)
            .context("verify pinned read-only Reader catalog")?,
    );
    let config = Config::read(&reader)?;
    let mut registry = Registry::open(&reader, false)?;
    registry.new_session()?;
    let recovery = registry.monitor_writes();
    let app = Arc::new(HttpApp {
        registry: Mutex::new(registry),
    });
    let address = SocketAddr::new(config.sync_bind.ip(), browser_http::HTTP_PORT);

    eprintln!("reader-hermit: HTTP-only production backend starting");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::select! {
            _ = recovery => anyhow::bail!("registry checkpoint unconfirmed, reopen durable state"),
            result = browser_http::run(address, app, snapshot) => result,
        }
    })
}

#[cfg(not(target_os = "hermit"))]
fn main() {
    eprintln!("reader-hermit must be built for x86_64-unknown-hermit");
}
