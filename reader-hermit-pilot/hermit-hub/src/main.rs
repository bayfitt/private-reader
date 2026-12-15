use anyhow::{bail, Result};
use reader_hub::{catalog, service};
use sha2::{Digest, Sha256};
use std::path::Path;

fn run_serve(args: &[String]) -> Result<()> {
    let (keys, root, pin, bind4, adapter_peer, public_v6, stun) = match args {
        [op, keys, root, pin, bind4, adapter_peer, public_v6, stun] if op == "serve" => (
            keys.as_str(),
            root.as_str(),
            pin.as_str(),
            bind4.as_str(),
            adapter_peer.as_str(),
            public_v6.as_str(),
            stun.as_str(),
        ),
        _ => bail!("invalid serve arguments"),
    };
    let db = catalog::load(Path::new(root), pin, false)?;
    let bind4 = bind4.parse()?;
    #[cfg(target_os = "hermit")]
    {
        let adapter_peer = adapter_peer.parse()?;
        let public_v6 = if public_v6 == "-" {
            None
        } else {
            Some(public_v6.parse()?)
        };
        let stun = if stun == "-" { None } else { Some(stun) };
        service::serve(Path::new(keys), db, bind4, adapter_peer, public_v6, stun)
    }
    #[cfg(not(target_os = "hermit"))]
    {
        let _ = (adapter_peer, stun);
        let bind6 = if public_v6 == "-" {
            None
        } else {
            Some(public_v6.parse::<std::net::SocketAddrV6>()?.ip().to_owned())
        };
        service::serve(Path::new(keys), db, bind4, bind6)
    }
}

fn run_verify(args: &[String]) -> Result<()> {
    let [op, root, pin, targets @ ..] = args else {
        bail!("invalid verify arguments")
    };
    if op != "verify" {
        bail!("invalid operation")
    }
    let db = catalog::load(Path::new(root), pin, false)?;
    for target in targets {
        let response = reader_snapshot::api::read(&db, target)?;
        println!(
            "{}\t{}\t{}\t{}",
            response.code,
            response.content_type,
            response.body.len(),
            hex::encode(Sha256::digest(response.body))
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("serve") => run_serve(&args),
        Some("verify") => run_verify(&args),
        _ => bail!(
            "usage: reader-hermit-wg-hub verify SNAPSHOT MANIFEST_SHA256 [TARGET ...] | serve KEYS SNAPSHOT MANIFEST_SHA256 ADAPTER_IPV4 ADAPTER_PEER PUBLIC_V6_OR_DASH STUN_SERVERS_OR_DASH"
        ),
    }
}
