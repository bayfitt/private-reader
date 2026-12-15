//! Disposable NIC-free boot only. PID 1 supervises the confined broker.
use anyhow::{ensure, Context, Result};
use std::{fs, io, os::fd::AsRawFd};

fn check_io() -> Result<()> {
    let path = "/var/lib/append-test";
    fs::write(path, b"abc")?;
    let file = fs::OpenOptions::new().read(true).append(true).open(path)?;
    file.try_lock()?;
    let call = |nr, buf: &mut [u8], offset: i64, flags: u32| -> io::Result<usize> {
        let vec = libc::iovec {
            iov_base: buf.as_mut_ptr().cast(),
            iov_len: buf.len(),
        };
        // SAFETY: one valid live buffer, split offset ABI (x86_64).
        let n = unsafe { libc::syscall(nr, file.as_raw_fd(), &vec, 1usize, offset, 0usize, flags) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    };
    let write = libc::SYS_pwritev2;
    ensure!(call(write, &mut [b'X'], 1, 0x20)? == 1);
    ensure!(call(write, &mut [b'Y'], 0, 0)? == 1);
    ensure!(call(write, &mut [b'Z'], 0, 0x10)? == 1);
    for flags in [0x30, 0x80000000] {
        ensure!(
            call(write, &mut [0], 0, flags)
                .err()
                .and_then(|e| e.raw_os_error())
                == Some(libc::EINVAL)
        );
    }
    let mut result = [0; 5];
    ensure!(
        call(libc::SYS_preadv2, &mut result, 0, 0)? == 5 && &result == b"aXcYZ",
        "bad append semantics {result:?}"
    );
    // Explicit offsets must leave f_pos at zero. The -1 form uses f_pos.
    ensure!(call(write, &mut [b'Q'], -1, 0x20)? == 1);
    ensure!(call(libc::SYS_preadv2, &mut result, 0, 0x20)? == 5 && &result == b"QXcYZ");
    file.unlock()?;
    // Exercise POSIX record locks separately from flock.
    for kind in [libc::F_WRLCK, libc::F_UNLCK] {
        let mut lock = libc::flock {
            l_type: kind as _,
            l_whence: libc::SEEK_SET as _,
            l_start: 0,
            l_len: 1,
            l_pid: 0,
        };
        // SAFETY: the descriptor and lock record live across this call.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &mut lock) } < 0 {
            return Err(io::Error::last_os_error()).context("fcntl(F_SETLK)");
        }
    }
    eprintln!("offline preadv2/pwritev2 NOAPPEND, append, EINVAL, fcntl and flock verified");
    Ok(())
}

fn boot_child() -> Result<()> {
    crate::sandbox::install_guest_seccomp()?;
    eprintln!("offline guest seccomp active");
    check_io().context("vectored I/O")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::spawn(async { tokio::time::sleep(std::time::Duration::from_millis(1)).await })
            .await?;
        eprintln!("offline Tokio worker and timer verified");
        crate::offline::run().await.context("Arti init")
    })?;
    drop(runtime);
    redb_marker()?;
    Ok(())
}

pub fn run() -> Result<()> {
    // SAFETY: PID 1 is single-threaded before Tokio. Only the child starts it.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error().into());
    }
    if pid == 0 {
        child_exit(boot_child());
    }
    let status = wait_for(pid)?;
    ensure!(
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
        "offline Arti child failed status={status}"
    );
    eprintln!("offline Arti verified");
    expect_sigsys(ForbiddenSyscall::Fchown)?;
    expect_sigsys(ForbiddenSyscall::AfPacket)?;
    Ok(())
}

fn child_exit(result: Result<()>) -> ! {
    let status = match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("offline failed: {error:#}");
            1
        }
    };
    // SAFETY: the child must leave without running parent-side destructors.
    unsafe { libc::_exit(status) }
}

fn wait_for(pid: libc::pid_t) -> Result<libc::c_int> {
    let mut status = 0;
    loop {
        // SAFETY: wait for the child and write to a valid status word.
        let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
        if waited == pid {
            return Ok(status);
        }
        if waited < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ForbiddenSyscall {
    Fchown,
    AfPacket,
}

impl ForbiddenSyscall {
    fn name(self) -> &'static str {
        match self {
            Self::Fchown => "fchown",
            Self::AfPacket => "AF_PACKET",
        }
    }
}

fn expect_sigsys(call: ForbiddenSyscall) -> Result<()> {
    // SAFETY: this child only installs the filter and makes one forbidden
    // syscall. A separate child is used for each call so both are observed.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error().into());
    }
    if pid == 0 {
        if let Err(error) = crate::sandbox::install_guest_seccomp() {
            eprintln!("offline {} filter setup failed: {error:#}", call.name());
            unsafe { libc::_exit(2) };
        }
        // SAFETY: the filter must kill this child before either call returns.
        unsafe {
            match call {
                ForbiddenSyscall::Fchown => {
                    let fd = libc::open(
                        c"/var/lib/arti-probe/cache/dir.redb".as_ptr(),
                        libc::O_RDONLY | libc::O_CLOEXEC,
                    );
                    if fd < 0 {
                        libc::_exit(3);
                    }
                    let _ = libc::syscall(libc::SYS_fchown, fd, 0u32, 0u32);
                }
                ForbiddenSyscall::AfPacket => {
                    let _ = libc::socket(libc::AF_PACKET, libc::SOCK_RAW, 0);
                }
            }
            libc::_exit(4);
        }
    }
    let status = wait_for(pid)?;
    ensure!(
        libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGSYS,
        "offline {} child was not killed by SIGSYS (status={status})",
        call.name()
    );
    eprintln!("offline {} SIGSYS verified", call.name());
    Ok(())
}

// Arti owns the redb store while its client/runtime is alive. Open the existing
// file only after both have dropped, then commit and read back a boot marker.
fn redb_marker() -> Result<()> {
    use redb::{Database, ReadableTable, TableDefinition};

    const BOOT_TABLE: TableDefinition<&str, u64> = TableDefinition::new("probe_boot");
    let db = Database::open("/var/lib/arti-probe/cache/dir.redb")
        .context("open existing Arti redb store")?;
    let tx = db.begin_write()?;
    let (previous, boot) = {
        let mut table = tx.open_table(BOOT_TABLE)?;
        let previous = table.get("count")?.map(|value| value.value()).unwrap_or(0);
        let boot = previous
            .checked_add(1)
            .context("redb boot marker overflow")?;
        table.insert("count", boot)?;
        (previous, boot)
    };
    tx.commit()?;

    let read = db.begin_read()?;
    let table = read.open_table(BOOT_TABLE)?;
    let committed = table
        .get("count")?
        .map(|value| value.value())
        .context("committed redb boot marker missing")?;
    ensure!(
        committed == boot,
        "redb marker readback {committed} != {boot}"
    );
    eprintln!("offline redb previous={previous} committed boot={boot}");
    Ok(())
}
