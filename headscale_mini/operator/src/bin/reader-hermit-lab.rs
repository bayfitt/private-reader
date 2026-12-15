//! Execute a Hermit WG proof with its own /30 link and no external route.
//! Nothing configured here is visible in the caller's network namespace.
#![forbid(unsafe_code)]
use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::Write,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
};

const POLICY: &str = r#"
table inet reader_hermit_proof {
  chain input {
    type filter hook input priority filter; policy drop;
    iifname "lo" accept
    iifname "wgtest" ip saddr 10.0.4.2 ip daddr 10.0.4.1 udp sport 51820 udp dport { 51820, 9000, 32768-60999 } accept
  }
  chain output {
    type filter hook output priority filter; policy drop;
    oifname "lo" accept
    oifname "wgtest" ip saddr 10.0.4.1 ip daddr 10.0.4.2 udp sport { 51820, 9000, 32768-60999 } udp dport 51820 accept
  }
  chain forward {
    type filter hook forward priority filter; policy drop;
  }
}
"#;

fn main() -> Result<()> {
    let mut argv = env::args_os().skip(1);
    let command = argv
        .next()
        .context("usage: reader-hermit-lab PROGRAM [ARG ...]")?;
    let net = fs::read_link("/proc/self/ns/net")?;
    if !rustix::process::getuid().is_root() {
        return Err(Command::new("/usr/bin/unshare")
            .args(["--user", "--map-root-user", "--net", "--"])
            .arg(env::current_exe()?)
            .env("HERM_ANCHOR", net)
            .arg(command)
            .args(argv)
            .exec()
            .into());
    }
    let uid = fs::read_to_string("/proc/self/uid_map")?;
    ensure!(
        env::var_os("HERM_ANCHOR").is_some_and(|id| id != net.as_os_str())
            && matches!(uid.split_whitespace().collect::<Vec<_>>().as_slice(),["0",actual,"1"] if *actual!="0")
            && fs::read_to_string("/proc/self/net/dev")?
                .lines()
                .skip(2)
                .map(|l| l.split(':').next().unwrap_or("").trim())
                .eq(["lo"]),
        "requires a fresh nonprivileged network namespace"
    );
    for args in [
        &["link", "set", "lo", "up"][..],
        &["tuntap", "add", "dev", "wgtest", "mode", "tap", "user", "0"],
        &["address", "add", "10.0.4.1/30", "dev", "wgtest"],
        &["link", "set", "wgtest", "up"],
    ] {
        ensure!(
            Command::new("/usr/sbin/ip").args(args).status()?.success(),
            "could not set up isolated link"
        );
    }
    let mut child = Command::new("/usr/sbin/nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .context("nft")?
        .write_all(POLICY.as_bytes())?;
    ensure!(child.wait()?.success(), "isolated link policy");
    Err(Command::new(command)
        .env_remove("HERM_ANCHOR")
        .args(argv)
        .exec()
        .into())
}
