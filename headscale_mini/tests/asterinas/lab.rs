//! Disposable independent WireGuard interoperability fixture. Excluded from
//! both production binaries. Only creates a fresh registry in the isolated lab.
use crate::state::{self, Registry};
use anyhow::{ensure, Result};
use std::{fs, os::unix::fs::DirBuilderExt, path::Path};

#[test]
#[ignore = "run in the live-net.sh private server lab only"]
fn seed_empty_lab() -> Result<()> {
    let tmp = Path::new("/tmp");
    ensure!(
        fs::read_to_string("/proc/self/uid_map")?
            .split_whitespace()
            .last()
            == Some("1"),
        "isolated fixture only"
    );
    ensure!(
        std::env::current_dir()?.parent() == Some(tmp),
        "use the private lab tmpfs"
    );
    let broker = Path::new("reader");
    fs::DirBuilder::new().mode(0o700).create(broker)?;
    let hub = state::node_key(&fs::read_to_string("hub.node")?)?;
    let node = state::node_key(&fs::read_to_string("peer.node")?)?;
    let mut db = Registry::open(broker, true)?;
    let token = db.issue()?;
    let ip = db.register(control_proto::public(&state::random()?), node, &token)?;
    ensure!(ip == [100, 64, 0, 2], "unexpected lab assignment");
    let root = state::read_key(broker, "psk-root.key")?;
    let psk =
        peer_wire::device_psk(&root, &hub, &node).map_err(|_| anyhow::anyhow!("PSK derivation"))?;
    state::atomic_write(Path::new("./peer.psk"), &psk)
}
