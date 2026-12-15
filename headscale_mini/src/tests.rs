use super::*;
use control_proto::update::Receiver;
use serde_json::{json, Value};
use std::{io::Read as _, path::PathBuf, time::Duration};
use tokio::time::timeout;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(hex::encode(state::random().unwrap()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let cfg = json!({"hub_key":node(1),"endpoint":"203.0.113.9:51820","sync_bind":"127.0.0.1:9001","sync_hub":"127.0.0.1:51820",
            "discovery":["descriptor:x25519:zprrmiv6dv6sjfl7sfbsvlj5vunpgcdfevz7m23ltlvtccxjqbka"]});
        fs::write(path.join("config.json"), cfg.to_string()).unwrap();
        Registry::open(&path, true).unwrap();
        Self(path)
    }
    fn controller(&self) -> Arc<Controller> {
        let db = Registry::open(&self.0, false).unwrap();
        let (updates, _) = watch::channel(db.table());
        Arc::new(Controller {
            config: configured(&self.0).unwrap(),
            secret: read_key(&self.0, "noise.key").unwrap(),
            db: Mutex::new(db),
            updates,
        })
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn node(n: u8) -> String {
    format!(
        "nodekey:{}",
        hex::encode(x25519_dalek::x25519(
            [n; 32],
            x25519_dalek::X25519_BASEPOINT_BYTES
        ))
    )
}
fn register(c: &Controller, id: u8, device: u8, auth: &str) -> Result<bytes::Bytes> {
    c.route(
        [id; 32],
        "/machine/register",
        json!({"NodeKey":node(device),"Auth":{"AuthKey":auth}})
            .to_string()
            .as_bytes(),
    )
}
fn map(c: &Controller, id: u8, device: u8, format: &str) -> Result<Value> {
    let b = c.route(
        [id; 32],
        "/machine/map",
        json!({"NodeKey":node(device),"Stream":true,"Compress":format})
            .to_string()
            .as_bytes(),
    )?;
    assert_eq!(u32::from_le_bytes(b[..4].try_into()?) as usize, b.len() - 4);
    let out = if format == "zstd" {
        let frame = &b[4..];
        assert_eq!(&frame[..4], &[0x28, 0xb5, 0x2f, 0xfd]);
        let mut decoder = ruzstd::decoding::StreamingDecoder::new(frame)?;
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded)?;
        decoded
    } else {
        b[4..].to_vec()
    };
    Ok(serde_json::from_slice(&out)?)
}

#[test]
fn single_hub_and_persistence() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    assert!(Registry::open(&f.0, false).is_err());
    let invite = c.db.lock().unwrap().issue()?;
    assert!(register(&c, 2, 1, &invite).is_err());
    assert!(register(&c, 2, 2, "wrong").is_err());
    register(&c, 2, 2, &invite)?;
    assert!(register(&c, 3, 3, &invite).is_err());
    let second = c.db.lock().unwrap().issue()?;
    assert!(register(&c, 3, 2, &second).is_err());
    register(&c, 3, 3, &second)?;
    assert!(map(&c, 2, 3, "").is_err());
    let update = json!({"NodeKey":node(2),"Stream":false,"Endpoints":["192.0.2.44:4444"]});
    assert!(c
        .route([2; 32], "/machine/map", update.to_string().as_bytes())?
        .is_empty());
    for id in [2, 3] {
        let v = map(&c, id, id, "")?;
        assert_eq!(v, map(&c, id, id, "zstd")?);
        assert_eq!(v["Node"]["Addresses"], json!([format!("100.64.0.{id}/32")]));
        assert_eq!(v["Peers"].as_array().unwrap().len(), 1);
        assert_eq!(v["Peers"][0]["AllowedIPs"], json!(["100.64.0.1/32"]));
        assert_eq!(v["Peers"][0]["Key"], node(1));
        assert_eq!(v["Peers"][0]["Endpoints"], json!(["203.0.113.9:51820"]));
        for hidden in [
            node(5 - id),
            format!("100.64.0.{}/32", 5 - id),
            "192.0.2.44".into(),
            invite.clone(),
        ] {
            assert!(!v.to_string().contains(&hidden))
        }
    }
    let data = fs::read(f.0.join("registry.postcard"))?;
    assert!(!data.windows(invite.len()).any(|b| b == invite.as_bytes()));
    assert!(data.windows(4).any(|b| b == [192, 0, 2, 44]));
    drop(c);
    let c = f.controller();
    assert_eq!(map(&c, 2, 2, "")?["Node"]["Addresses"][0], "100.64.0.2/32");
    assert!(register(&c, 4, 4, &invite).is_err());
    let rotate = c.db.lock().unwrap().issue()?;
    register(&c, 2, 4, &rotate)?;
    assert!(map(&c, 2, 2, "").is_err());
    assert_eq!(map(&c, 2, 4, "")?["Node"]["Addresses"][0], "100.64.0.2/32");
    c.db.lock().unwrap().revoke(state::node_key(&node(4))?)?;
    assert!(map(&c, 2, 4, "").is_err());
    Ok(())
}

#[test]
fn fail_closed_on_state_and_auth() -> Result<()> {
    let f = Fixture::new();
    assert!(onion::config(&[], None).is_err());
    assert!(onion::config(&["garbage".to_owned()], None).is_err());
    let config = configured(&f.0)?;
    onion::config(&config.discovery, Some("reader-standby"))?;
    fs::write(f.0.join("registry.postcard"), b"broken")?;
    assert!(Registry::open(&f.0, false).is_err());
    assert!(Registry::open(&f.0, true).is_err());
    Ok(())
}

#[tokio::test]
async fn live_sync_over_loopback() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    let signer = read_key(&f.0, "update.key")?;
    let hub_seed = state::random()?;
    let fixed = state::node_key(&node(1))?;
    let keys = sync::Keys {
        signer,
        hub_pin: control_proto::public(&hub_seed),
        hub: fixed,
        hints: Default::default(),
    };
    let hub = UdpSocket::bind("127.0.0.1:0").await?;
    let gate = UdpSocket::bind("127.0.0.1:0").await?;
    gate.connect(hub.local_addr()?).await?;
    hub.connect(gate.local_addr()?).await?;
    let service = tokio::spawn(sync::run(gate, keys, c.updates.subscribe()));
    let mut bytes = [0; 1201];
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let mut receiver = Receiver::new(control_proto::public(&signer), fixed, [7; 32]).unwrap();
    for cycle in 0..3 {
        if cycle == 1 {
            let token = c.db.lock().unwrap().issue()?;
            register(&c, 2, 2, &token)?;
        }
        if cycle == 2 {
            receiver = Receiver::new(control_proto::public(&signer), fixed, [8; 32]).unwrap();
        }
        let n = timeout(Duration::from_secs(3), hub.recv(&mut bytes)).await??;
        hub.send(&receiver.status(&bytes[..n], &[0; 32], now()).unwrap())
            .await?;
        assert!(timeout(Duration::from_millis(50), hub.recv(&mut bytes))
            .await
            .is_err());
        hub.send(&receiver.status(&bytes[..n], &hub_seed, now()).unwrap())
            .await?;
        let n = timeout(Duration::from_secs(2), hub.recv(&mut bytes)).await??;
        assert!(receiver
            .accept(&bytes[..n], now(), |entries| {
                assert_eq!(entries.len(), usize::from(cycle != 0));
                Ok(())
            })
            .unwrap());
        assert!(receiver
            .accept(&bytes[..n], now(), |_| panic!("replay"))
            .is_err());
    }
    service.abort();
    Ok(())
}

// Disabled unless explicitly requested. This listener only exists in a test
// binary and uses synthetic state, a random loopback port and one-time grants.
#[tokio::test]
#[ignore]
async fn reference_client_fixture() -> Result<()> {
    let f = Fixture::new();
    let c = f.controller();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let file = std::env::var("HSM_FIXTURE_FILE")?;
    let cfg = json!({"address":listener.local_addr()?,"invite":c.db.lock().unwrap().issue()?,"hub":node(1)});
    state::atomic_write(Path::new(&file), cfg.to_string().as_bytes())?;
    while let Ok(Ok((io, _))) = timeout(Duration::from_secs(180), listener.accept()).await {
        let controller = c.clone();
        tokio::spawn(async move {
            if let Err(e) = controller.serve(io).await {
                eprintln!("fixture: {e}");
            }
        });
    }
    Ok(())
}
