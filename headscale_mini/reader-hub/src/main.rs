#![forbid(unsafe_code)]
use anyhow::{Result, bail};
#[cfg(not(target_os = "hermit"))]
use reader_hub::service_adapter;
use reader_hub::{catalog, service};
use sha2::{Digest, Sha256};
#[cfg(not(target_os = "hermit"))]
use std::net::{SocketAddr, SocketAddrV6};
use std::path::Path;

fn serve_args(args: &[String]) -> Option<(&str, &str, &str, &str, Option<&str>)> {
    match args {
        [op, keys, root, pin, bind4] if op == "serve" => Some((keys, root, pin, bind4, None)),
        [op, keys, root, pin, bind4, bind6] if op == "serve" => {
            Some((keys, root, pin, bind4, Some(bind6)))
        }
        _ => None,
    }
}

#[cfg(not(target_os = "hermit"))]
fn serve_adapter_args(args: &[String]) -> Option<(&str, &str, &str, &str, &str, &str, &str)> {
    match args {
        [op, keys, root, pin, bind4, adapter_peer, public_v6, stun] if op == "serve-adapter" => {
            Some((keys, root, pin, bind4, adapter_peer, public_v6, stun))
        }
        _ => None,
    }
}

#[cfg(not(target_os = "hermit"))]
fn optional_public_v6(value: &str) -> Result<Option<SocketAddrV6>> {
    if value == "-" {
        return Ok(None);
    }
    match value.parse::<SocketAddr>()? {
        SocketAddr::V6(address) => Ok(Some(address)),
        SocketAddr::V4(_) => bail!("PUBLIC_V6 must be an IPv6 socket address or -"),
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(not(target_os = "hermit"))]
    if let Some((keys, root, pin, bind4, adapter_peer, public_v6, stun)) = serve_adapter_args(&args)
    {
        let db = catalog::load_for_adapter(Path::new(root), pin)?;
        let bind4 = bind4.parse()?;
        let adapter_peer = adapter_peer.parse()?;
        let public_v6 = optional_public_v6(public_v6)?;
        let stun = (stun != "-").then_some(stun);
        return service_adapter::serve_adapter(
            Path::new(keys),
            db,
            bind4,
            adapter_peer,
            public_v6,
            stun,
        );
    }
    if let Some((keys, root, pin, bind4, bind6)) = serve_args(&args) {
        let db = catalog::load(Path::new(root), pin, true)?;
        let bind4 = bind4.parse()?;
        let bind6 = bind6.map(str::parse).transpose()?;
        return service::serve(Path::new(keys), db, bind4, bind6);
    }
    match args.as_slice() {
        [op, root, pin, targets @ ..] if op == "verify" => {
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
        _ => bail!(
            "usage: reader-hub verify SNAPSHOT MANIFEST_SHA256 [TARGET ...] | serve KEYS SNAPSHOT MANIFEST_SHA256 BIND_IPV4 [BIND_IPV6] | serve-adapter KEYS SNAPSHOT MANIFEST_SHA256 BIND_IPV4 ADAPTER_PEER PUBLIC_V6|- STUN|-"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::serve_args;

    #[test]
    fn serve_keeps_ipv4_only_form_and_accepts_one_optional_ipv6_last_arg() {
        let ipv4_only = ["serve", "keys", "snapshot", "pin", "0.0.0.0"].map(str::to_owned);
        assert_eq!(
            serve_args(&ipv4_only),
            Some(("keys", "snapshot", "pin", "0.0.0.0", None))
        );

        let dual_stack = ["serve", "keys", "snapshot", "pin", "0.0.0.0", "::"].map(str::to_owned);
        assert_eq!(
            serve_args(&dual_stack),
            Some(("keys", "snapshot", "pin", "0.0.0.0", Some("::")))
        );

        let extra =
            ["serve", "keys", "snapshot", "pin", "0.0.0.0", "::", "extra"].map(str::to_owned);
        assert_eq!(serve_args(&extra), None);
    }
}
