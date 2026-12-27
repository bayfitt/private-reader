//! Verify the root, then hand off to the broker or supervise the optional hub.
use std::{
    ffi::CStr,
    fs::{self, File},
    io::{self, Read},
    net::{Ipv4Addr, UdpSocket},
    os::unix::{
        fs::{symlink, FileExt, PermissionsExt},
        process::CommandExt,
    },
    process::{Child, Command},
    thread,
    time::Duration,
};

const BROKER: &str = "/bin/headscale_mini";
const HUB: &str = "/sbin/reader-hub";
const HUB_KEYS: &str = "/var/lib/hub-keys";
const CORPUS: &str = "/corpus";
const CORPUS_PIN: &str = "/corpus-manifest.sha256";
const HUB_BIND: &str = "127.0.0.1";

fn mount(src: &CStr, dir: &CStr, fs: &CStr) -> io::Result<()> {
    // SAFETY: all C strings live through the syscall and data is optional.
    let status = unsafe {
        libc::mount(
            src.as_ptr(),
            dir.as_ptr(),
            fs.as_ptr(),
            libc::MS_NODEV
                | libc::MS_NOSUID
                | libc::MS_NOEXEC
                | if fs == c"puzzlefs" {
                    libc::MS_RDONLY
                } else {
                    0
                },
            std::ptr::null(),
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!(
            "mount {dir:?}: {}",
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

fn check_mount(mounts: &str, dir: &str, kind: &str, mode: &str) -> io::Result<()> {
    for line in mounts.lines() {
        let mut parts = line.split_ascii_whitespace().skip(1);
        if parts.next() == Some(dir)
            && parts.next() == Some(kind)
            && parts
                .next()
                .is_some_and(|flags| flags.split(',').any(|flag| flag == mode))
        {
            eprintln!("puzzle-init: {line}");
            return Ok(());
        }
    }
    Err(io::Error::other(format!(
        "expected {dir} {kind} {mode}, got {mounts}"
    )))
}

fn verify_root() -> io::Result<()> {
    let mounts = fs::read_to_string("/proc/mounts")?;
    check_mount(&mounts, "/", "puzzlefs", "ro")?;
    match File::create_new("/must-be-read-only") {
        Err(e) if e.raw_os_error() == Some(libc::EROFS) => {
            eprintln!("puzzle-init: create on / returned EROFS")
        }
        other => {
            return Err(io::Error::other(format!(
                "root write check failed: {other:?}"
            )))
        }
    }
    let fixture = "/etc/read-test";
    for (name, action) in [
        (
            "open for write",
            File::options().write(true).open(fixture).map(drop),
        ),
        ("truncate", File::create(fixture).map(drop)),
        (
            "chmod",
            fs::set_permissions(fixture, fs::Permissions::from_mode(0o600)),
        ),
        ("rename", fs::rename(fixture, "/etc/moved")),
        ("unlink", fs::remove_file(fixture)),
        ("rmdir", fs::remove_dir("/tmp")),
    ] {
        if action.as_ref().err().and_then(io::Error::raw_os_error) != Some(libc::EROFS) {
            return Err(io::Error::other(format!(
                "{name} expected EROFS, got {action:?}"
            )));
        }
    }
    eprintln!("puzzle-init: write, truncate, chmod, rename, unlink and rmdir returned EROFS");
    let link = fs::read_link("/bin/reader")?;
    let names = fs::read_dir("/bin")?
        .map(|item| item.map(|entry| entry.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    if link != std::path::Path::new("headscale_mini") || names != ["headscale_mini", "reader"] {
        return Err(io::Error::other("incorrect symlink or directory listing"));
    }
    let mut elf = [0; 4];
    let mut broker = File::open("/bin/reader")?;
    if let Err(e) = broker.read_exact(&mut elf) {
        if e.raw_os_error() == Some(libc::EIO) {
            eprintln!("puzzle-init: /bin/headscale_mini read returned EIO");
        }
        return Err(e);
    }
    if &elf != b"\x7fELF" {
        return Err(io::Error::other("invalid executable header"));
    }
    eprintln!("puzzle-init: readdir, symlink and ELF read passed");
    // Check an unaligned read spanning at least two 64 KiB maximum chunks,
    // then request data across EOF and repeat a read from the middle.
    let fixture = File::open("/etc/read-test")?;
    let mut buf = vec![0u8; 90_000];
    for (offset, len) in [(12_345u64, buf.len()), (65_534, 24)] {
        fixture.read_exact_at(&mut buf[..len], offset)?;
        if buf[..len]
            .iter()
            .enumerate()
            .any(|(i, &b)| b != ((offset + i as u64) % 251) as u8)
        {
            return Err(io::Error::other("cross-chunk read mismatch"));
        }
    }
    if fixture.read_at(&mut buf, 131_100)? != 3 || fixture.read_at(&mut buf, 131_103)? != 0 {
        return Err(io::Error::other("bad EOF handling"));
    }
    eprintln!("puzzle-init: partial, repeated and EOF reads passed");
    Ok(())
}

fn single_guest_enabled(cmdline: &str) -> bool {
    cmdline
        .split_ascii_whitespace()
        .any(|arg| arg == "hsm.single_guest=1")
}

fn read_pin(path: &str) -> io::Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > 66 {
        return Err(io::Error::other("invalid corpus manifest pin file"));
    }
    let contents = fs::read_to_string(path)?;
    let pin = contents.strip_suffix('\n').unwrap_or(&contents);
    let pin = pin.strip_suffix('\r').unwrap_or(pin);
    if pin.len() != 64 || !pin.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::other("invalid corpus manifest pin"));
    }
    Ok(pin.to_owned())
}

fn loopback_socket() -> io::Result<UdpSocket> {
    UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
}

fn ensure_loopback() -> io::Result<()> {
    let socket = loopback_socket()
        .map_err(|error| io::Error::other(format!("Asterinas loopback is unavailable: {error}")))?;
    drop(socket);
    eprintln!("puzzle-init: loopback ready");
    Ok(())
}

fn stop_child(child: &mut Child) -> io::Result<()> {
    let _ = child.kill();
    child.wait().map(|_| ())
}

fn stop_pair(broker: &mut Child, hub: &mut Child) {
    let _ = broker.kill();
    let _ = hub.kill();
    let _ = broker.wait();
    let _ = hub.wait();
}

fn supervise(broker: &mut Child, hub: &mut Child) -> io::Result<()> {
    loop {
        let broker_status = match broker.try_wait() {
            Ok(status) => status,
            Err(error) => {
                stop_pair(broker, hub);
                return Err(io::Error::other(format!("wait for broker: {error}")));
            }
        };
        if let Some(status) = broker_status {
            return match stop_child(hub) {
                Ok(()) => Err(io::Error::other(format!("broker exited: {status}"))),
                Err(error) => Err(io::Error::other(format!(
                    "broker exited: {status}; stop hub: {error}"
                ))),
            };
        }

        let hub_status = match hub.try_wait() {
            Ok(status) => status,
            Err(error) => {
                stop_pair(broker, hub);
                return Err(io::Error::other(format!("wait for hub: {error}")));
            }
        };
        if let Some(status) = hub_status {
            return match stop_child(broker) {
                Ok(()) => Err(io::Error::other(format!("reader hub exited: {status}"))),
                Err(error) => Err(io::Error::other(format!(
                    "reader hub exited: {status}; stop broker: {error}"
                ))),
            };
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn hub_option<'a>(cmdline: &'a str, name: &str) -> &'a str {
    cmdline
        .split_ascii_whitespace()
        .find_map(|arg| arg.strip_prefix(name))
        .unwrap_or("-")
}

fn launch_single_guest(pin: &str, cmdline: &str) -> io::Result<()> {
    ensure_loopback()?;
    let mut hub = Command::new(HUB);
    if cmdline
        .split_ascii_whitespace()
        .any(|arg| arg == "hsm.hub_adapter=1")
    {
        hub.args([
            "serve-adapter",
            HUB_KEYS,
            CORPUS,
            pin,
            "10.0.2.15",
            "10.0.2.2:51821",
            hub_option(cmdline, "hsm.hub_v6="),
            hub_option(cmdline, "hsm.hub_stun="),
        ]);
    } else {
        hub.args(["serve", HUB_KEYS, CORPUS, pin, HUB_BIND]);
    }
    let mut hub = hub.spawn()?;
    let mut broker = match Command::new(BROKER).arg("run-asterinas-guest").spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = stop_child(&mut hub);
            return Err(error);
        }
    };
    eprintln!("puzzle-init: supervising broker and single-guest reader hub");
    supervise(&mut broker, &mut hub)
}

fn run() -> io::Result<()> {
    // Asterinas mounts devtmpfs for block root boot before starting /init.
    mount(c"proc", c"/proc", c"proc")?;
    verify_root()?;
    // Test replacement media on a second disk, keeping a usable root.
    let cmdline = fs::read_to_string("/proc/cmdline")?;
    if cmdline
        .split_ascii_whitespace()
        .any(|arg| arg == "pzfs_test_reject=1")
    {
        match mount(c"/dev/vdb", c"/var/lib", c"puzzlefs") {
            Err(err) => eprintln!("puzzle-init: secondary image mount rejected: {err}"),
            Ok(()) => return Err(io::Error::other("untrusted secondary image accepted")),
        }
        return Ok(());
    }
    mount(c"/dev/vdb", c"/var/lib", c"ext2")?;
    check_mount(
        &fs::read_to_string("/proc/mounts")?,
        "/var/lib",
        "ext2",
        "rw",
    )?;
    mount(c"tmpfs", c"/state", c"tmpfs")?;
    // The broker uses two 32 MiB snapshot slots. Keep the backing file on
    // ext2 and unpack its verified contents to tmpfs on each boot.
    let slots = "/var/lib/reader.slots";
    let meta = fs::symlink_metadata(slots)?;
    if !meta.is_file() || meta.len() != 64 * 1024 * 1024 {
        return Err(io::Error::other("invalid ext2 snapshot backing file"));
    }
    symlink(slots, "/dev/reader-slots")?;
    if single_guest_enabled(&cmdline) {
        let pin = read_pin(CORPUS_PIN)?;
        return launch_single_guest(&pin, &cmdline);
    }
    eprintln!("puzzle-init: handing off to broker");
    Err(Command::new(BROKER).exec())
}

fn main() {
    if std::process::id() != 1 {
        eprintln!("puzzle-init requires PID 1");
        std::process::exit(1);
    }
    if let Err(e) = run() {
        eprintln!("puzzle-init: startup or service failure: {e}");
    }
    // SAFETY: these no-pointer calls only run as the isolated guest's PID 1.
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_AUTOBOOT);
    }
    loop {
        std::thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::{read_pin, single_guest_enabled};
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn single_guest_flag_requires_an_exact_argument() {
        assert!(single_guest_enabled("console=ttyS0 hsm.single_guest=1"));
        assert!(!single_guest_enabled("console=ttyS0 hsm.single_guest=0"));
        assert!(!single_guest_enabled("console=ttyS0 xhsm.single_guest=1"));
    }

    #[test]
    fn fixture_pin_accepts_one_optional_line_ending_and_rejects_bad_input() {
        let path = std::env::temp_dir().join(format!("puzzle-init-pin-{}", std::process::id()));
        let pin = "a".repeat(64);
        fs::write(&path, format!("{pin}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        assert_eq!(read_pin(path.to_str().unwrap()).unwrap(), pin);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&path, "not-a-pin\n").unwrap();
        assert!(read_pin(path.to_str().unwrap()).is_err());
        fs::remove_file(path).unwrap();
    }
}
