//! The CLI owns a private pair of Linux NATs and their exchange. Start the
//! Reader wifi AVD first. Only the AVD uses the extra client-side route.
extern crate alloc;
include!(concat!(env!("OUT_DIR"), "/codec.rs"));
mod links;
mod nat;
mod netns;
mod probe;

use anyhow::{bail, ensure, Context, Result};
use netns::Namespace;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, OpenOptionsExt},
        io::AsRawFd,
        net::{UnixListener, UnixStream},
    },
    process::ExitCode,
    time::Duration,
};

const USAGE: &str =
    "reader-isp start|serve [--tor-uplink] | set PHONE [SERVER] | probe | stats | status | stop";
const MODES: [&str; 4] = ["direct_eim", "strict_sym", "udp_block", "public_hub"];
const TIMEOUT: Duration = Duration::from_secs(8);

fn mode_args(args: &[&str]) -> Result<[String; 2]> {
    let (a, b) = match args {
        ["public_hub"] => ("direct_eim", "public_hub"),
        [a] => (*a, "direct_eim"),
        [a, b] => (*a, *b),
        _ => bail!("expected a phone mode and optional server mode"),
    };
    ensure!(
        MODES[..3].contains(&a) && MODES.contains(&b),
        "invalid mode"
    );
    Ok([a.to_owned(), b.to_owned()])
}

struct Lab {
    phone: Namespace,
    home: Namespace,
    _reflectors: probe::Exchange,
    ix: Namespace,
    srv: Namespace,
    modes: [String; 2],
    epoch: u16,
}

impl Lab {
    fn build() -> Result<Self> {
        let (a, b, ix, srv) = (
            Namespace::new("isp_a")?,
            Namespace::new("isp_b")?,
            Namespace::new("inet_ix")?,
            Namespace::new("test_srv")?,
        );
        links::build(a.tid, b.tid, ix.tid, srv.tid).context("create routed link pairs")?;
        srv.run(|| nat::apply(include_str!("server.nft")))
            .context("server egress policy")?;
        let reflectors = probe::Exchange::new(&ix)?;
        let mut lab = Self {
            phone: a,
            home: b,
            ix,
            srv,
            _reflectors: reflectors,
            modes: mode_args(&["direct_eim"])?,
            epoch: 0,
        };
        lab.set(lab.modes.clone())?;
        Ok(lab)
    }
    fn set(&mut self, modes: [String; 2]) -> Result<()> {
        let epoch = self
            .epoch
            .checked_add(1)
            .context("restart the lab before reusing a conntrack zone")?;
        let a = nat::rules("a", &modes[0], epoch)?;
        let b = nat::rules("b", &modes[1], epoch)?;
        self.phone.run(|| nat::apply(&a)).context("phone NAT")?;
        // A transaction is atomic per router. Never acknowledge a mixed pair.
        if let Err(error) = self.home.run(|| nat::apply(&b)) {
            let previous = nat::rules("a", &self.modes[0], self.epoch.max(1))?;
            self.phone
                .run(|| nat::apply(&previous))
                .context("phone rollback")?;
            return Err(error.context("hub NAT"));
        }
        self.modes = modes;
        self.epoch = epoch;
        Ok(())
    }
    fn status(&self) -> Value {
        json!({"ok":true,"epoch":self.epoch,"modes":self.modes,"isp_a":self.phone.tid,
            "isp_b":self.home.tid,"inet_ix":self.ix.tid,"test_srv":self.srv.tid,"pid":std::process::id()})
    }
    fn handle(&mut self, command: &str) -> Result<Value> {
        let words = command.split_whitespace().collect::<Vec<_>>();
        match words.as_slice() {
            ["status"] => Ok(self.status()),
            ["stats"] => Ok(json!({"ok":true,"modes":self.modes,"epoch":self.epoch,
                    "phone":self.phone.run(||counters(&nat::apply("list counters ip\n")?))?,
                    "home":self.home.run(||counters(&nat::apply("list counters ip\n")?))?})),
            ["probe"] => probe::run(&self.srv, &self.modes),
            ["set", args @ ..] => {
                self.set(mode_args(args)?)?;
                Ok(self.status())
            }
            ["stop"] => Ok(json!({"ok":true,"stopping":true})),
            _ => bail!("{USAGE}"),
        }
    }
}

fn counters(text: &str) -> Result<Value> {
    let mut counts = json!({});
    for part in text.split("counter ").skip(1) {
        let mut tokens = part.split_whitespace();
        let key = tokens.next().context("counter name")?;
        ensure!(tokens.any(|s| s == "packets"), "missing packet counter");
        counts[key] = json!(tokens.next().context("packets")?.parse::<u64>()?);
    }
    ensure!(counts["peer_attempts"].is_number(), "missing ISP counters");
    Ok(counts)
}

fn supervise(socket: &UnixListener) -> Result<()> {
    let (owner, _) = netns::marker()?;
    let mut lab = Lab::build()?;
    println!("{}", lab.status());
    let mut fds = [
        libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    while netns::marker().is_ok_and(|(pid, _)| pid == owner) {
        // The supervisor's pipe is closed if its parent is interrupted.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 1000) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.into());
        }
        if fds[1].revents != 0 {
            break;
        }
        if fds[0].revents & libc::POLLIN == 0 {
            continue;
        }
        let (mut peer, _) = socket.accept()?;
        peer.set_read_timeout(Some(Duration::from_secs(1)))?;
        peer.set_write_timeout(Some(TIMEOUT))?;
        let mut command = String::new();
        if (&peer).take(97).read_to_string(&mut command).is_err() || command.len() > 96 {
            continue;
        }
        let response = lab
            .handle(&command)
            .unwrap_or_else(|e| json!({"ok":false,"error":format!("{e:#}")}));
        let _ = writeln!(peer, "{response}");
        if command.trim() == "stop" {
            break;
        }
    }
    Ok(())
}

fn inside() -> Result<()> {
    netns::check_inside()?;
    let dir = netns::lab_dir()?.join("wifi");
    let lock = fs::OpenOptions::new()
        .create(true)
        .mode(0o600)
        .write(true)
        .truncate(false)
        .open(dir.join("isp.lock"))?;
    lock.try_lock().context("ISP lab already active")?;
    let path = dir.join("isp.sock");
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(meta.file_type().is_socket(), "unexpected socket path");
        fs::remove_file(&path)?;
    }
    // The socket can only select these fixed tests. It accepts no paths,
    // arbitrary Netlink payloads, executable names or host interfaces.
    unsafe {
        libc::umask(0o077);
    }
    let socket = UnixListener::bind(&path)?;
    let base = concat!(
        "delete table inet reader_lab\n",
        include_str!("../../src/wifi.nft")
    );
    let active=format!("{base}\ninsert rule inet reader_lab output ip daddr 162.159.207.0 oifname \"readerwan\" drop\n");
    let result = nat::apply(&active)
        .context("lab guard")
        .and_then(|_| supervise(&socket));
    let cleanup = links::cleanup();
    let restore = nat::apply(base);
    fs::remove_file(path)?;
    result?;
    cleanup?;
    restore?;
    Ok(())
}

fn client(words: &[&str]) -> Result<bool> {
    let dir = netns::lab_dir()?.join("wifi");
    let mut socket = UnixStream::connect(dir.join("isp.sock")).context("ISP lab is not running")?;
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.write_all(words.join(" ").as_bytes())?;
    socket.shutdown(std::net::Shutdown::Write)?;
    let response: Value = serde_json::from_reader(socket.take(16 * 1024))?;
    println!("{response}");
    Ok(response["ok"] == true)
}

fn run() -> Result<bool> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        ["start"] => netns::start(false)?,
        ["start", "--tor-uplink"] => netns::start(true)?,
        ["serve"] => netns::serve(false)?,
        ["serve", "--tor-uplink"] => netns::serve(true)?,
        ["__inside"] => inside()?,
        ["set", ..] | ["probe" | "stats" | "status" | "stop"] => return client(&args),
        ["--help" | "help"] => println!("{}", json!({"usage":USAGE,"modes":MODES})),
        _ => bail!("{USAGE}"),
    }
    Ok(true)
}
fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{}", json!({"ok":false,"error":format!("{e:#}")}));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_has_no_arbitrary_rule_or_interface_input() {
        assert_eq!(
            mode_args(&["strict_sym"]).unwrap(),
            ["strict_sym", "direct_eim"]
        );
        assert_eq!(
            mode_args(&["public_hub"]).unwrap(),
            ["direct_eim", "public_hub"]
        );
        assert!(mode_args(&["public_hub", "direct_eim"]).is_err());
        assert!(mode_args(&["x\nflush"]).is_err());
        assert!(mode_args(&[]).is_err());
    }
    #[test]
    fn parse_only_named_counters() {
        let values =
            counters("table ip reader_isp { counter peer_attempts { packets 23 bytes 1028 } }")
                .unwrap();
        assert_eq!(values["peer_attempts"], 23);
        assert!(counters("no tables").is_err());
    }
}
