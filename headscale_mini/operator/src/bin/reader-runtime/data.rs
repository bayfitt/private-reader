//! Private read path. Public sockets are inherited from the parent, never
//! opened by the print process or an untrusted guest.
use super::*;
use reader_operator::events::Watch;

pub(super) struct Data {
    server: Process,
    link: Option<Process>,
    renderer: Option<Process>,
    retry: Instant,
}

fn start_renderer(base: &Path, cfg: &Config, dir: &Path) -> Result<Process> {
    let mut cmd = sandbox(base, "reader-print");
    cmd.arg("--ro-bind").arg(&cfg.snapshot).arg("/corpus");
    let mode = if cfg.hermit {
        "hermit"
    } else {
        let socket = dir.join("print/print.sock");
        if socket.try_exists()? {
            fs::remove_file(socket)?;
        }
        cmd.arg("--unshare-net")
            .arg("--bind")
            .arg(dir.join("print"))
            .arg("/ipc");
        "unix"
    };
    Process::spawn(cmd.args(["--", "/reader-print", mode, &cfg.corpus_pin]))
}

fn hermit(base: &Path, cfg: &Config, lab: bool, stun: &str, watch: &mut Watch) -> Result<Process> {
    let mut cmd = sandbox(base, "uhyve");
    for (name, dest) in [
        ("reader-hermit-wg-hub", "/reader"),
        ("ld-linux-x86-64.so.2", "/ld.so"),
        ("libc.so.6", "/lib/libc.so.6"),
        ("libgcc_s.so.1", "/lib/libgcc_s.so.1"),
    ] {
        cmd.arg("--ro-bind")
            .arg(base.join("bin").join(name))
            .arg(dest);
    }
    cmd.arg("--ro-bind")
        .arg(&cfg.snapshot)
        .arg("/corpus")
        .arg("--ro-bind")
        .arg(base.join("keys"))
        .arg("/keys")
        .args([
            "--dev-bind",
            "/dev/kvm",
            "/dev/kvm",
            "--dev-bind",
            "/dev/net/tun",
            "/dev/net/tun",
            "--ro-bind",
            "/sys/devices/system/cpu",
            "/sys/devices/system/cpu",
            // Uhyve installs a Landlock rule on /etc/. Give it an empty
            // directory inside the sandbox without exposing host config.
            "--dir",
            "/etc",
            "--dir",
            "/tmp/uhyve",
            "--",
            "/ld.so",
            "--inhibit-cache",
            "--library-path",
            "/lib",
            "/uhyve",
            "--file-isolation",
            "strict",
            "--tempdir",
            "/tmp/uhyve",
            "--net=tap:wgtest",
            "--memory-size",
            "512MiB",
            "--cpu-count",
            "1",
            "--file-mapping",
            "/corpus/manifest.bin:/root/manifest.bin",
        ]);
    let mut shards = Vec::new();
    for entry in fs::read_dir(&cfg.snapshot)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().context("invalid shard name")?;
        if name == "manifest.bin" {
            continue;
        }
        let suffix = name
            .strip_prefix("shard-")
            .and_then(|s| s.strip_suffix(".rkyv"))
            .context("unexpected snapshot file")?;
        ensure!(
            entry.file_type()?.is_file()
                && (6..=8).contains(&suffix.len())
                && suffix.bytes().all(|b| b.is_ascii_digit()),
            "unexpected shard path"
        );
        shards.push(name.to_string());
    }
    ensure!(!shards.is_empty() && shards.len() <= 4096, "shard limit");
    shards.sort_unstable();
    for name in shards {
        cmd.arg("--file-mapping")
            .arg(format!("/corpus/{name}:/root/{name}"));
    }
    for name in [
        "broker-addr",
        "broker-update.pub",
        "hub-update.key",
        "hub-update.pub",
        "psk-root.key",
        "wireguard.key",
    ] {
        ensure!(
            base.join("keys").join(name).symlink_metadata()?.is_file(),
            "invalid key entry"
        );
        cmd.arg("--file-mapping")
            .arg(format!("/keys/{name}:/root/{name}"));
    }
    let v6 = if lab {
        "-".to_owned()
    } else {
        let endpoints: Value =
            serde_json::from_reader(File::open(base.join("state/endpoints.json"))?)?;
        let addr: SocketAddr = endpoints["v6"]
            .as_str()
            .context("missing public endpoint")?
            .parse()?;
        ensure!(
            addr.is_ipv6() && addr.port() == PORT && permitted(addr),
            "invalid public endpoint"
        );
        addr.to_string()
    };
    cmd.args([
        "/reader",
        "--",
        "ip=10.0.4.2/30:10.0.4.1",
        "--",
        "serve",
        "/root",
        "/root",
        &cfg.corpus_pin,
        "10.0.4.2",
        "10.0.4.1:51820",
        &v6,
        if stun.is_empty() || lab { "-" } else { stun },
    ]);
    watch.attach(&mut cmd, false)?;
    Process::spawn(&mut cmd)
}

pub(super) fn start(
    base: &Path,
    cfg: &Config,
    lab: bool,
    dir: &Path,
    watch: &mut Watch,
) -> Result<Data> {
    let name = if cfg.hermit {
        "reader-hermit-link"
    } else {
        "reader-hub"
    };
    let mut hub = sandbox(base, name);
    let stun = cfg
        .reflectors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    if !lab {
        hub.arg("--ro-bind")
            .arg(dir.join("pass"))
            .arg("/pass")
            .args([
                "--setenv",
                "READER_HUB_SOCKETS",
                "/pass",
                "--setenv",
                "READER_STUN_SERVERS",
                &stun,
            ]);
    }
    fs::create_dir(dir.join("print"))?;
    let renderer = start_renderer(base, cfg, dir)?;
    let (server, link) = if cfg.hermit {
        // Neither private files nor the corpus are mounted in the socket bridge.
        let adapter = Process::spawn(hub.args(["--", "/reader-hermit-link"]))?;
        (hermit(base, cfg, lab, &stun, watch)?, Some(adapter))
    } else {
        hub.arg("--ro-bind")
            .arg(base.join("keys"))
            .arg("/keys")
            .arg("--ro-bind")
            .arg(&cfg.snapshot)
            .arg("/corpus")
            .arg("--ro-bind")
            .arg(dir.join("print"))
            .arg("/ipc")
            .args(["--symlink", "/ipc/print.sock", "/print.sock"]);
        watch.attach(&mut hub, false)?;
        let server = Process::spawn(hub.args([
            "--",
            "/reader-hub",
            "serve",
            "/keys",
            "/corpus",
            &cfg.corpus_pin,
            BRIDGE,
        ]))?;
        (server, None)
    };
    Ok(Data {
        server,
        link,
        renderer: Some(renderer),
        retry: Instant::now(),
    })
}
impl Data {
    pub(super) fn check(&mut self, base: &Path, cfg: &Config, dir: &Path) -> Result<()> {
        self.server.check("content server")?;
        if let Some(p) = self.link.as_mut() {
            p.check("private UDP adapter")?;
        }
        // Printing has its own failure domain. Recreate just this worker
        // without invalidating a reader lease or restarting the broker.
        if self
            .renderer
            .as_mut()
            .is_some_and(|r| r.check("renderer").is_err())
        {
            self.renderer = None;
            eprintln!("Renderer exited; client fallback available");
        }
        if self.renderer.is_none() && Instant::now() >= self.retry {
            self.retry = Instant::now() + Duration::from_secs(30);
            self.renderer = start_renderer(base, cfg, dir).ok();
        }
        Ok(())
    }
}
