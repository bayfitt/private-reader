use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

pub const SERIAL: &str = "emulator-5580";
const PORT: &str = "5580";
const ANIMATIONS: [&str; 3] = [
    "window_animation_scale",
    "transition_animation_scale",
    "animator_duration_scale",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Phone,
    Compact,
    Wifi,
}

impl Profile {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "phone" => Ok(Self::Phone),
            "compact" => Ok(Self::Compact),
            "wifi" => Ok(Self::Wifi),
            _ => bail!("expected phone, compact or wifi, no external devices accepted"),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Compact => "compact",
            Self::Wifi => "wifi",
        }
    }
    pub fn avd(self) -> &'static str {
        match self {
            Self::Phone => "ReaderOnePlus35",
            Self::Compact => "ReaderCompact36",
            Self::Wifi => "ReaderWifi35",
        }
    }
    pub fn size(self) -> (u32, u32) {
        match self {
            Self::Phone | Self::Wifi => (1440, 3216),
            Self::Compact => (1080, 2400),
        }
    }
    fn parameters(self) -> (&'static str, &'static str, &'static str, &'static str) {
        // API, memory page, density, requested guest RAM
        match self {
            Self::Phone | Self::Wifi => ("35", "4096", "640", "2560"),
            Self::Compact => ("36", "16384", "420", "2304"),
        }
    }
}

#[derive(Clone)]
pub struct Lab {
    root: PathBuf,
}

#[derive(Debug, Deserialize, Serialize)]
struct Active {
    pid: u32,
    net: String,
    profile: Profile,
    #[serde(default)]
    network_only: bool,
}

pub struct Device<'a> {
    lab: &'a Lab,
    active: Active,
}

fn ns(pid: &str) -> Result<String> {
    let link = fs::read_link(format!("/proc/{pid}/ns/net"))?;
    Ok(link
        .to_str()
        .context("invalid namespace identifier")?
        .to_owned())
}

pub fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(())
}

impl Lab {
    pub fn open() -> Result<Self> {
        let root = if let Some(dir) = env::var_os("READER_LAB_ROOT") {
            PathBuf::from(dir)
        } else {
            PathBuf::from(env::var_os("HOME").context("HOME not set")?)
                .join(".local/share/private-reader-android-emulator")
        };
        ensure!(root.is_absolute(), "lab root must be absolute");
        ensure!(
            root.join("sdk/platform-tools/adb").is_file(),
            "missing dedicated lab SDK at {}",
            root.display()
        );
        private_dir(&root.join("lab"))?;
        Ok(Self { root })
    }
    pub fn lock(&self, name: &str) -> Result<File> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.root.join(format!("lab/{name}.lock")))?;
        file.try_lock().context("another lab command is running")?;
        Ok(file)
    }
    fn dir(&self, p: Profile) -> PathBuf {
        self.root.join("lab").join(p.name())
    }
    fn marker(&self) -> PathBuf {
        self.root.join("lab/active.json")
    }
    fn adb(&self) -> PathBuf {
        self.root.join("sdk/platform-tools/adb")
    }
    fn isolated_env(&self, command: &mut Command, profile: Profile) {
        // Neither the host adb server/keys nor an inherited display can enter a run.
        let lab = self.dir(profile);
        let sdk = self.root.join("sdk");
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("HOME", lab.join("home"))
            .env("ANDROID_AVD_HOME", self.root.join("avd"))
            .env("ANDROID_SDK_ROOT", &sdk)
            .env("ANDROID_HOME", &sdk)
            .env("ANDROID_USER_HOME", lab.join("user"))
            .env("XDG_RUNTIME_DIR", lab.join("runtime"))
            .env("TMPDIR", lab.join("tmp"))
            .env("ADB_MDNS_AUTO_CONNECT", "0")
            .stdin(Stdio::null());
    }

    pub fn active(&self) -> Result<Option<Device<'_>>> {
        let data = match fs::read(self.marker()) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let active: Active = serde_json::from_slice(&data)?;
        if !Path::new(&format!("/proc/{}", active.pid)).exists() {
            return Ok(None);
        }
        let device = Device { lab: self, active };
        device.verify_owner()?;
        Ok(Some(device))
    }
    pub fn start(&self, profile: Profile, network_only: bool) -> Result<Value> {
        ensure!(!network_only || profile == Profile::Wifi, "requires wifi");
        if let Some(d) = self.active()? {
            ensure!(
                d.profile() == profile && d.network_only() == network_only,
                "another profile is running, stop it first"
            );
            return if network_only {
                Ok(d.network_status())
            } else {
                d.ready()
            };
        }
        let dir = self.dir(profile);
        if profile == Profile::Wifi && !network_only {
            self.wifi_avd()?;
        }
        for sub in ["home", "tmp", "user", "runtime"] {
            private_dir(&dir.join(sub))?;
        }
        for resource in [
            "display-support/usr/bin/xwfb-run",
            "sdk/emulator/emulator",
            &format!("avd/{}.avd/config.ini", profile.avd()),
        ] {
            ensure!(
                network_only || self.root.join(resource).is_file(),
                "missing {resource}"
            );
        }
        let log = dir.join("emulator.log");
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&log)?;
        // The controller holds the write end for its entire lifetime. When it exits
        // (including crashes), slirp sees EOF and removes the private TAP.
        let (rx, tx) = io::pipe()?;
        let mut exit_fd = (profile == Profile::Wifi).then_some(rx);
        let mut session = Command::new("/usr/bin/setsid")
            .args([
                "/usr/bin/unshare",
                "--map-root-user",
                "--user",
                "--net",
                "--",
            ])
            .arg(env::current_exe()?)
            .args(["__serve", profile.name()])
            .args(network_only.then_some("--network-only"))
            .current_dir(&self.root)
            .stdin(tx)
            .stdout(file.try_clone()?)
            .stderr(file.try_clone()?)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(210);
        let mut detail = String::new();
        while Instant::now() < deadline {
            if let Some(status) = session.try_wait()? {
                bail!("emulator exited ({status}), see {}", log.display());
            }
            if let Some(d) = self.active()? {
                ensure!(d.profile() == profile, "unexpected lab profile");
                if let Some(fd) = exit_fd.take() {
                    d.attach_nat(fd, &file)?;
                }
                if network_only {
                    return Ok(d.network_status());
                }
                match d.booted() {
                    Ok(true) => return d.ready(),
                    Ok(false) => detail = "Android boot incomplete".into(),
                    Err(e) => detail = e.to_string(),
                }
            }
            sleep(Duration::from_secs(1));
        }
        bail!("boot timeout ({detail}), see {}", log.display())
    }
    fn wifi_avd(&self) -> Result<()> {
        let profiles = self.root.join("avd");
        let dst = profiles.join("ReaderWifi35.avd");
        let ini = profiles.join("ReaderWifi35.ini");
        // Only reuse the hardware description. Never copy app data, identities or snapshots.
        if !ini.try_exists()? {
            let template = fs::read_to_string(profiles.join("ReaderOnePlus35.avd/config.ini"))?;
            ensure!(
                template.contains("AvdId = ReaderOnePlus35")
                    && !template
                        .lines()
                        .any(|s| s.starts_with("disk.dataPartition.path")),
                "unexpected AVD template"
            );
            private_dir(&dst)?;
            let mut conf = File::create_new(dst.join("config.ini"))?;
            conf.write_all(
                template
                    .replace("ReaderOnePlus35", "ReaderWifi35")
                    .replace("OnePlus size", "isolated Wi-Fi")
                    .as_bytes(),
            )?;
            // The SDK's first-run check reserves 7.2 GiB for a 6 GiB logical
            // disk even though the AVD writes to a sparse QCOW overlay.
            let raw = dst.join("initial-data.raw");
            let disk = dst.join("userdata-qemu.img");
            ensure!(!disk.try_exists()?, "existing Wi-Fi guest disk");
            File::create_new(&raw)?.set_len(6 << 30)?;
            let format = Command::new(self.root.join("sdk/emulator/bin64/mkfs.ext4"))
                .args(["-q","-F","-t","ext4","-b","4096","-I","256","-O",
                    "none,has_journal,ext_attr,resize_inode,filetype,extent,sparse_super,large_file,uninit_bg"])
                .arg(&raw).status()?;
            ensure!(format.success(), "empty Android userdata format failed");
            let convert = Command::new("/usr/bin/qemu-img")
                .args(["convert", "-O", "qcow2"])
                .arg(&raw)
                .arg(&disk)
                .status()?;
            fs::remove_file(raw)?;
            ensure!(convert.success(), "sparse Wi-Fi AVD image creation failed");
            writeln!(
                File::create_new(&ini)?,
                "avd.ini.encoding=UTF-8\npath={}\ntarget=android-35",
                dst.display()
            )?;
        }
        let data = fs::read_to_string(ini)?;
        ensure!(
            data.lines().find(|s| s.starts_with("path="))
                == Some(format!("path={}", dst.display()).as_str())
                && dst.canonicalize()? == dst,
            "unexpected Wi-Fi AVD location"
        );
        Ok(())
    }
    pub fn stop(&self) -> Result<Value> {
        if let Some(d) = self.active()? {
            if d.network_only() {
                std::os::unix::net::UnixStream::connect(
                    self.root.join(format!("lab/stop-{}.sock", d.active.pid)),
                )?;
            } else {
                d.check_name()?;
                let _ = d.shell("sync");
                // Some emulator versions close the console before acknowledging kill.
                let _ = d.text(&["emu", "kill"]);
            }
            for _ in 0..120 {
                if !self.marker().exists() {
                    return Ok(json!({"ok":true,"running":false,"profile":d.profile()}));
                }
                sleep(Duration::from_millis(250));
            }
            bail!("emulator did not confirm shutdown")
        }
        Ok(json!({"ok":true,"running":false}))
    }
}

impl Device<'_> {
    pub fn network_only(&self) -> bool {
        self.active.network_only
    }
    pub fn network_status(&self) -> Value {
        json!({"ok":true, "running":true, "profile":"wifi", "network_only":true, "android":false})
    }
    fn attach_nat(&self, fd: io::PipeReader, log: &File) -> Result<()> {
        self.verify_owner()?;
        ensure!(self.profile() == Profile::Wifi, "offline profile");
        // No host bridge, port forwards, DNS proxy or changes to host firewall/routing.
        let mut slirp = Command::new("/usr/bin/setsid")
            .arg("/usr/bin/slirp4netns")
            .args([
                "--configure",
                "--mtu=1500",
                "--cidr=10.79.43.0/24",
                "--disable-host-loopback",
                "--disable-dns",
                "--enable-seccomp",
                "--enable-sandbox",
                "--exit-fd=0",
                "--ready-fd=1",
                &self.active.pid.to_string(),
                "readerwan",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(fd)
            .stdout(Stdio::piped())
            .stderr(log.try_clone()?)
            .spawn()?;
        let mut ready = [0];
        slirp
            .stdout
            .take()
            .context("missing NAT readiness pipe")?
            .read_exact(&mut ready)
            .context("private NAT failed, see emulator.log")?;
        ensure!(slirp.try_wait()?.is_none(), "NAT exited during startup");
        Ok(())
    }
    pub fn profile(&self) -> Profile {
        self.active.profile
    }
    fn verify_owner(&self) -> Result<()> {
        let pid = self.active.pid.to_string();
        let net = ns(&pid)?;
        ensure!(
            net == self.active.net && net != ns("self")?,
            "refusing stale or host network namespace"
        );
        let cmd = fs::read(format!("/proc/{pid}/cmdline"))?;
        let args: Vec<_> = cmd.split(|b| *b == 0).collect();
        ensure!(
            args.get(1) == Some(&b"__serve".as_slice())
                && args.get(2) == Some(&self.profile().name().as_bytes())
                && (args.get(3) == Some(&b"--network-only".as_slice())) == self.network_only(),
            "lab controller identity changed"
        );
        Ok(())
    }
    pub(crate) fn adb_command(&self, timeout_seconds: u32) -> Result<Command> {
        self.verify_owner()?;
        ensure!(
            !self.network_only(),
            "network-only lab has no Android device"
        );
        let mut command = Command::new("/usr/bin/timeout");
        self.lab.isolated_env(&mut command, self.profile());
        command
            .arg(timeout_seconds.to_string())
            .args([
                "/usr/bin/nsenter",
                "--target",
                &self.active.pid.to_string(),
                "--user",
                "--net",
                "--preserve-credentials",
                "--",
            ])
            .arg(self.lab.adb())
            .args(["-s", SERIAL]);
        Ok(command)
    }
    pub fn bytes(&self, args: &[&str]) -> Result<Vec<u8>> {
        let output = self
            .adb_command(if args.first() == Some(&"install") {
                120
            } else {
                25
            })?
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "lab adb {} failed ({})",
            args.first().unwrap_or(&""),
            output.status
        );
        Ok(output.stdout)
    }
    pub fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.bytes(args)?)?.trim().to_owned())
    }
    pub fn shell(&self, command: &str) -> Result<String> {
        self.text(&["shell", command])
    }
    fn check_name(&self) -> Result<()> {
        let answer = self.text(&["emu", "avd", "name"])?;
        ensure!(
            answer.lines().next().map(str::trim) == Some(self.profile().avd()),
            "refusing unexpected AVD"
        );
        Ok(())
    }
    fn booted(&self) -> Result<bool> {
        if self.text(&["get-state"])? != "device" {
            return Ok(false);
        }
        self.check_name()?;
        Ok(self.shell("getprop sys.boot_completed")? == "1")
    }
    fn ready(&self) -> Result<Value> {
        ensure!(
            self.booted()? && self.shell("getprop ro.kernel.qemu")? == "1",
            "guest is not a booted emulator"
        );
        self.shell(&format!("wm density {}", self.profile().parameters().2))?;
        for key in ANIMATIONS {
            self.shell(&format!("settings put global {key} 0"))?;
        }
        // Keep the system's one-time immersive tutorial out of app gestures.
        self.shell("settings put secure immersive_mode_confirmations confirmed")?;
        self.shell("input keyevent KEYCODE_WAKEUP && wm dismiss-keyguard")?;
        if self.profile() == Profile::Wifi
            && !self
                .shell("cmd wifi status")?
                .contains("connected to \"AndroidWifi\"")
        {
            self.shell(
                "cmd wifi set-wifi-enabled enabled && cmd wifi connect-network AndroidWifi open",
            )?;
        }
        self.status()
    }
    pub fn wake(&self) -> Result<()> {
        self.check_name()?;
        self.shell("input keyevent KEYCODE_WAKEUP && wm dismiss-keyguard")?;
        Ok(())
    }
    /// Test live sockets after the launcher is gone. Never rely on Android's
    /// last cached network validation, and never address a physical device.
    pub fn egress(&self, exchange: bool) -> Result<Value> {
        self.verify_owner()?;
        ensure!(
            self.profile() == Profile::Wifi,
            "egress requires the isolated wifi profile"
        );
        self.check_name()?;
        let dev = fs::read_to_string(format!("/proc/{}/net/dev", self.active.pid))?;
        let has = |name: &str| {
            dev.lines()
                .any(|l| l.split_once(':').is_some_and(|(n, _)| n.trim() == name))
        };
        ensure!(
            has("readerwan") && has("phone0") == exchange,
            "select the matching uplink or exchange mode"
        );
        let src = self.lab.root.join("profilers/reader-guest-probe");
        ensure!(src.is_file(), "install the x86_64 lab-only WAN probe first");
        self.bytes(&[
            "push",
            src.to_str().context("invalid probe path")?,
            "/data/local/tmp/reader-guest-probe",
        ])?;
        self.shell("chmod 700 /data/local/tmp/reader-guest-probe")?;
        let mut result: Value = serde_json::from_str(&self.shell(if exchange {
            "/data/local/tmp/reader-guest-probe --exchange </dev/null"
        } else {
            "/data/local/tmp/reader-guest-probe </dev/null"
        })?)?;
        result["ok"] = json!(
            result["http_204"] == true
                && if exchange {
                    result["simulated"] == true
                } else {
                    result["udp_a"] == true && result["udp_b"] == true
                }
        );
        Ok(result)
    }

    pub fn status(&self) -> Result<Value> {
        ensure!(self.booted()?, "lab is not ready");
        let profile = self.profile();
        let (api, page, density, _) = profile.parameters();
        let (width, height) = profile.size();
        let details=self.shell("getprop ro.kernel.qemu; getprop ro.build.version.sdk; getconf PAGE_SIZE; getprop ro.product.cpu.abi; getconf CLK_TCK")?;
        let fields: Vec<_> = details.lines().collect();
        ensure!(
            fields.len() == 5 && fields[..4] == ["1", api, page, "x86_64"],
            "unexpected emulator ABI, API or page size"
        );
        let size = self.shell("wm size")?;
        let dpi = self.shell("wm density")?;
        let last = |s: &str| {
            s.lines()
                .last()
                .and_then(|l| l.split_whitespace().last())
                .unwrap_or("")
                .to_owned()
        };
        ensure!(
            last(&size) == format!("{width}x{height}") && last(&dpi) == density,
            "unexpected display size or density"
        );
        for key in ANIMATIONS {
            ensure!(
                self.shell(&format!("settings get global {key}"))?
                    .parse::<f64>()?
                    == 0.0,
                "animations still enabled"
            )
        }
        let gles = self.shell("dumpsys SurfaceFlinger | grep -m 1 '^GLES:'")?;
        let software = ["swiftshader", "llvmpipe", "softpipe"]
            .iter()
            .any(|tag| gles.to_lowercase().contains(tag));
        ensure!(
            !gles.is_empty() && !software,
            "hardware graphics unavailable"
        );
        let network = if profile == Profile::Wifi {
            let links = fs::read_to_string(format!("/proc/{}/net/dev", self.active.pid))?;
            ensure!(
                links
                    .lines()
                    .any(|s| s.trim_start().starts_with("readerwan:")),
                "private NAT is down"
            );
            "isolated-nat44"
        } else {
            "isolated"
        };
        Ok(
            json!({"ok":true,"running":true,"serial":SERIAL,"profile":profile,"avd":profile.avd(),
            "api":api.parse::<u32>()?,"page_bytes":page.parse::<u32>()?,"abi":fields[3],"ticks_per_sec":fields[4].parse::<u64>()?,
            "width":width,"height":height,"density":density.parse::<u32>()?,"animations":false,"network":network,
            "gpu":gles.trim_start_matches("GLES: ").trim()}),
        )
    }
}

// Private child. Never bring an interface up in the host namespace.
pub fn serve(profile: Profile, network_only: bool) -> Result<Value> {
    let mapping = fs::read_to_string("/proc/self/uid_map")?;
    let ids: Vec<_> = mapping.split_whitespace().collect();
    ensure!(
        ids.len() == 3 && ids[0] == "0" && ids[1] != "0" && ids[2] == "1",
        "expected mapped user namespace"
    );
    let dev = fs::read_to_string("/proc/net/dev")?;
    let links: Vec<_> = dev
        .lines()
        .skip(2)
        .filter_map(|l| l.split_once(':').map(|(n, _)| n.trim()))
        .collect();
    ensure!(
        links == ["lo"],
        "lab requires an isolated network namespace"
    );
    let lab = Lab::open()?;
    let _lock = lab.lock("avd")?;
    ensure!(
        Command::new("/usr/bin/ip")
            .args(["link", "set", "lo", "up"])
            .status()?
            .success(),
        "private loopback failed"
    );
    if profile == Profile::Wifi {
        // This runs only in the fresh mapped user/net namespace checked above.
        let mut nft = Command::new("/usr/sbin/nft")
            .args(["-f", "-"])
            .stdin(Stdio::piped())
            .spawn()?;
        nft.stdin
            .take()
            .context("nft stdin")?
            .write_all(include_bytes!("wifi.nft"))?;
        ensure!(nft.wait()?.success(), "private WAN filter failed");
    }
    let active = Active {
        pid: std::process::id(),
        net: ns("self")?,
        profile,
        network_only,
    };
    if network_only {
        ensure!(profile == Profile::Wifi, "requires wifi");
        // Reuse the same guarded namespace, NAT lifetime and ISP rules for
        // native transport trials. Never start adbd or a graphics process.
        let socket = lab.root.join(format!("lab/stop-{}.sock", active.pid));
        let stop = std::os::unix::net::UnixListener::bind(&socket)?;
        let temp = lab.marker().with_extension("tmp");
        fs::write(&temp, serde_json::to_vec(&active)?)?;
        fs::rename(&temp, lab.marker())?;
        let end = stop.accept();
        fs::remove_file(lab.marker())?;
        fs::remove_file(socket)?;
        end?;
        return Ok(json!({"ok":true, "network_only":true}));
    }
    let mut server = Command::new(lab.adb());
    lab.isolated_env(&mut server, profile);
    ensure!(
        server
            .args(["--one-device", SERIAL, "start-server"])
            .status()?
            .success(),
        "private adb failed"
    );
    let result = (|| -> Result<()> {
        let temp = lab.marker().with_extension("tmp");
        fs::write(&temp, serde_json::to_vec(&active)?)?;
        fs::rename(&temp, lab.marker())?;
        let usr = lab.root.join("display-support/usr");
        let libs = usr.join("lib/x86_64-linux-gnu");
        let l = libs.display();
        let mut x = Command::new(usr.join("bin/xwfb-run"));
        lab.isolated_env(&mut x, profile);
        let status=x.env("PATH",format!("{}/bin:{}/sdk/platform-tools:/usr/bin:/bin",usr.display(),lab.root.display()))
            .env("PYTHONPATH",usr.join("lib/python3/dist-packages"))
            .env("LD_LIBRARY_PATH",format!("{l}:{l}/weston"))
            .env("WESTON_MODULE_MAP",format!("headless-backend.so={l}/libweston-14/headless-backend.so;gl-renderer.so={l}/libweston-14/gl-renderer.so;kiosk-shell.so={l}/weston/kiosk-shell.so"))
            .args(["-c","weston","-e"]).arg(lab.dir(profile).join("display.log"))
            .args(["--compositor-args=--renderer=gl","--compositor-args=--shell=kiosk-shell.so",
                   "--server-args=-nolisten","--server-args=tcp","--"])
            .arg(lab.root.join("sdk/emulator/emulator"))
            .args(["-avd",profile.avd(),"-port",PORT,"-no-window","-no-audio","-no-snapshot",
                   "-no-boot-anim","-no-metrics","-gpu","host","-feature","-Vulkan","-accel","on",
                   "-memory",profile.parameters().3,"-no-sim"])
            .args(if profile==Profile::Wifi { &["-dns-server","1.1.1.1,8.8.8.8"][..] } else {&[]})
            .status()?;
        ensure!(status.success(), "emulator failed");
        Ok(())
    })();
    let _ = server_reset(&lab, profile);
    let _ = fs::remove_file(lab.marker());
    result?;
    Ok(json!({"ok":true}))
}

fn server_reset(lab: &Lab, profile: Profile) -> Result<()> {
    let mut c = Command::new(lab.adb());
    lab.isolated_env(&mut c, profile);
    c.args(["-s", SERIAL, "kill-server"]).status()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_dedicated_targets() {
        assert_eq!(SERIAL, format!("emulator-{PORT}"));
        for name in [
            "emulator-5554",
            "usb",
            "192.0.2.3:5555",
            "--serial",
            "../phone",
        ] {
            assert!(Profile::parse(name).is_err());
        }
        assert_ne!(Profile::Phone.avd(), Profile::Compact.avd());
        assert_ne!(Profile::Phone.avd(), Profile::Wifi.avd());
        assert_eq!(Profile::parse("wifi").unwrap(), Profile::Wifi);
    }
}
