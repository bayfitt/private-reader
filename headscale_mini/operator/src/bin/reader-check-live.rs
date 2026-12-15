//! Round-trip the private operator channel without creating or spending an invite.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};
use control_proto::admin::{Change, Status};
use reader_operator::{events::Health, live};
use std::path::PathBuf;

fn main() -> Result<()> {
    let [base]: [PathBuf; 1] = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("usage: reader-check-live PRIVATE_BASE"))?;
    let receipt = live::call(&base, Change::Inspect([0; 12]))?;
    ensure!(
        receipt.status == Status::Missing,
        "unexpected broker probe reply"
    );
    let health = Health::current(&base).context("missing or stale Reader health")?;
    println!(
        "{}",
        serde_json::json!({
            "signed_reply": true, "generation": receipt.generation,
            "hub_applied": receipt.hub_applied, "health": health
        })
    );
    ensure!(
        receipt.hub_applied && health.ready(),
        "Reader is still recovering"
    );
    Ok(())
}
