//! All setns calls below operate on descriptors from the Reader lab. The
//! supervisor never borrows the host's initial network for any setup step.
use anyhow::{anyhow, ensure, Context, Result};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    os::unix::{fs::MetadataExt, io::AsRawFd, process::CommandExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
};

pub fn lab_dir() -> Result<PathBuf> {
    let root = if let Some(dir) = env::var_os("READER_LAB_ROOT") {
        PathBuf::from(dir)
    } else {
        PathBuf::from(env::var_os("HOME").context("missing HOME")?)
            .join(".local/share/private-reader-android-emulator")
    };
    ensure!(root.is_absolute(), "lab root must be absolute");
    Ok(root.join("lab"))
}

pub fn marker() -> Result<(i32, String)> {
    let json: Value = serde_json::from_slice(
        &fs::read(lab_dir()?.join("active.json"))
            .context("start the isolated reader-lab wifi AVD first")?,
    )?;
    ensure!(json["profile"] == "wifi", "only the wifi lab is eligible");
    let pid = i32::try_from(json["pid"].as_u64().context("no controller")?)?;
    ensure!(pid > 1, "invalid controller");
    let cmd = fs::read(format!("/proc/{pid}/cmdline"))?;
    let parts = cmd.split(|&b| b == 0).collect::<Vec<_>>();
    ensure!(
        parts.get(1..3) == Some(&[b"__serve".as_slice(), b"wifi".as_slice()][..])
            && parts[0].ends_with(b"/reader-lab"),
        "not a wifi lab controller"
    );
    let inode = fs::read_link(format!("/proc/{pid}/ns/net"))?;
    ensure!(json["net"].as_str() == inode.to_str(), "stale controller");
    Ok((pid, inode.to_string_lossy().into_owned()))
}

pub fn check_inside() -> Result<()> {
    let (_, net) = marker()?;
    let ids = fs::read_to_string("/proc/self/uid_map")?;
    let ids = ids.split_whitespace().collect::<Vec<_>>();
    ensure!(
        ids.len() == 3
            && ids[0] == "0"
            && ids[1] != "0"
            && ids[2] == "1"
            && fs::read_link("/proc/self/ns/net")?.to_string_lossy() == net
            && fs::read_link("/proc/1/ns/net").map_or(true, |n| n.to_string_lossy() != net),
        "refusing to operate outside the mapped wifi namespace"
    );
    let devices = fs::read_to_string("/proc/net/dev")?;
    let names = devices
        .lines()
        .skip(2)
        .filter_map(|l| l.split_once(':').map(|(n, _)| n.trim()))
        .collect::<Vec<_>>();
    ensure!(
        names.len() == 2 && names.contains(&"lo") && names.contains(&"readerwan"),
        "unexpected lab devices"
    );
    Ok(())
}

pub fn sandboxed(mut cmd: Command) -> Result<Command> {
    let (pid, net) = marker()?;
    let uid = fs::metadata("/proc/self")?.uid();
    ensure!(
        uid != 0 && fs::metadata(format!("/proc/{pid}"))?.uid() == uid,
        "controller must be owned by this unprivileged user"
    );
    let user = File::open(format!("/proc/{pid}/ns/user"))?;
    let network = File::open(format!("/proc/{pid}/ns/net"))?;
    ensure!(
        network.metadata()?.ino() != fs::metadata("/proc/self/ns/net")?.ino()
            && format!("net:[{}]", network.metadata()?.ino()) == net,
        "wrong network namespace"
    );
    // The descriptors are opened before spawning and remain valid until exec.
    // Only async-signal-safe syscalls are made in the child before exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setns(user.as_raw_fd(), libc::CLONE_NEWUSER) < 0
                || libc::setns(network.as_raw_fd(), libc::CLONE_NEWNET) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(cmd)
}

// A namespace lives precisely as long as its owner. No system-wide namespace
// names, bind mounts, global sysctls, or unbounded background processes.
pub struct Namespace {
    pub tid: i32,
    release: Option<mpsc::Sender<()>>,
    handle: Option<thread::JoinHandle<()>>,
}
impl Namespace {
    pub fn new(name: &str) -> Result<Self> {
        let (ready, rx) = mpsc::sync_channel(1);
        let (release, hold) = mpsc::channel();
        let handle = thread::Builder::new().name(name.into()).spawn(move || {
            // A new disposable netns owned by the already mapped user.
            if unsafe { libc::unshare(libc::CLONE_NEWNET) } != 0 {
                let _ = ready.send(Err(io::Error::last_os_error()));
                return;
            }
            if ready.send(Ok(unsafe { libc::gettid() })).is_ok() {
                let _ = hold.recv();
            }
        })?;
        let tid = rx.recv()??;
        Ok(Self {
            tid,
            release: Some(release),
            handle: Some(handle),
        })
    }

    pub fn run<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce() -> Result<T> + Send,
        T: Send,
    {
        let file = File::open(format!("/proc/self/task/{}/ns/net", self.tid))?;
        thread::scope(|scope| {
            scope
                .spawn(move || {
                    if unsafe { libc::setns(file.as_raw_fd(), libc::CLONE_NEWNET) } < 0 {
                        return Err(io::Error::last_os_error().into());
                    }
                    f()
                })
                .join()
                .map_err(|_| anyhow!("lab worker panicked"))?
        })
    }
}
impl Drop for Namespace {
    fn drop(&mut self) {
        self.release.take();
        if let Some(t) = self.handle.take() {
            let _ = t.join();
        }
    }
}

struct Managed(Child);
impl Drop for Managed {
    fn drop(&mut self) {
        self.0.stdin.take();
        let _ = self.0.wait();
    }
}

// Keep the topology tied to the wifi AVD instead of an interactive terminal.
// The supervisor owns only this lab's worker and optional private TCP uplink.
pub fn start(live: bool) -> Result<()> {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    marker()?;
    let (rx, tx) = UnixStream::pair()?;
    rx.set_read_timeout(Some(std::time::Duration::from_secs(15)))?;
    let mut cmd = Command::new(env::current_exe()?);
    cmd.arg("serve");
    if live {
        cmd.arg("--tor-uplink");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(tx)))
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe and runs before executing our binary.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    drop(cmd);
    let mut ready = String::new();
    let reply = BufReader::new(rx).take(4096).read_line(&mut ready);
    let valid = reply.is_ok()
        && serde_json::from_str::<Value>(&ready)
            .is_ok_and(|msg| msg["ready"] == true && msg["server_tcp_uplink"] == live);
    if !valid {
        let _ = child.kill();
        let _ = child.wait();
        anyhow::bail!("lab did not start; check reader-isp status or run serve for details");
    }
    print!("{ready}");
    Ok(())
}

pub fn serve(live: bool) -> Result<()> {
    let mut cmd = Command::new(env::current_exe()?);
    cmd.arg("__inside")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    let mut worker = Managed(sandboxed(cmd)?.spawn()?);
    let mut ready = String::new();
    BufReader::new(worker.0.stdout.take().unwrap()).read_line(&mut ready)?;
    let status: Value = serde_json::from_str(&ready).context("lab setup failed")?;
    let tid = i32::try_from(status["test_srv"].as_u64().context("no test server")?)?;
    let pid = worker.0.id();
    let net = fs::metadata(format!("/proc/{pid}/task/{tid}/ns/net"))?;
    ensure!(
        net.ino() != fs::metadata("/proc/self/ns/net")?.ino()
            && net.ino() != fs::metadata(format!("/proc/{pid}/ns/net"))?.ino(),
        "refusing non-test slirp target"
    );
    let _uplink = if live {
        let mut child = Managed(
            Command::new("/usr/bin/slirp4netns")
                .args([
                    "--configure",
                    "--mtu=1500",
                    "--cidr=10.79.44.0/24",
                    "--disable-host-loopback",
                    "--disable-dns",
                    "--enable-seccomp",
                    "--enable-sandbox",
                    "--exit-fd=0",
                    "--ready-fd=1",
                    &tid.to_string(),
                    "readerwan",
                ])
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        child
            .0
            .stdout
            .take()
            .unwrap()
            .read_exact(&mut [0])
            .context("test TCP uplink unavailable")?;
        Some(child)
    } else {
        None
    };
    println!(
        "{}",
        serde_json::json!({"ready":true,"server_tcp_uplink":live,"lab":status})
    );
    // Child::wait closes stdin before waiting. Keep the liveness pipe in
    // the host supervisor until the foreground session ends.
    let _lease = worker.0.stdin.take().context("missing controller pipe")?;
    ensure!(
        worker.0.wait()?.success(),
        "lab supervisor stopped unexpectedly"
    );
    Ok(())
}
