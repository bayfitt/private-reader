//! Hand off the verified root to the unmodified, Snix-built broker as PID 1.
use std::{
    ffi::CStr,
    fs::{self, File},
    io::{self, Read},
    os::unix::{
        fs::{symlink, FileExt, PermissionsExt},
        process::CommandExt,
    },
    process::Command,
};

const BROKER: &str = "/bin/headscale_mini";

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

fn run() -> io::Result<()> {
    // Asterinas mounts devtmpfs for block root boot before starting /init.
    mount(c"proc", c"/proc", c"proc")?;
    verify_root()?;
    // Test replacement media on a second disk, keeping a usable root.
    if fs::read_to_string("/proc/cmdline")?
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
    eprintln!("puzzle-init: handing off to broker");
    Err(Command::new(BROKER).exec())
}

fn main() {
    if std::process::id() != 1 {
        eprintln!("puzzle-init requires PID 1");
        std::process::exit(1);
    }
    if let Err(e) = run() {
        eprintln!("puzzle-init: stopped before broker: {e}");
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
