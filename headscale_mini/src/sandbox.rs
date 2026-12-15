//! In-guest syscall confinement for the x86_64 PID 1.
//!
//! Call [`self_test`] and then [`install_guest_seccomp`] after boot setup has
//! finished, but before starting Tokio or any other threads. The filter is
//! intentionally an allowlist; syscall arguments are checked for socket
//! creation, socket pairs, thread creation, and the small `prctl` subset.

// On Firecracker a guest reset exits the VMM. Asterinas uses the i8042
// reset handler for this, while its power-off path expects QEMU's exit port.
#[cfg(feature = "asterinas")]
pub const SHUTDOWN_CMD: libc::c_int = libc::RB_AUTOBOOT;
#[cfg(not(feature = "asterinas"))]
pub const SHUTDOWN_CMD: libc::c_int = libc::RB_POWER_OFF;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux_x86_64 {
    use anyhow::{anyhow, Result};
    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, TargetArch,
    };
    use std::collections::BTreeMap;
    use std::convert::TryInto;

    type Rules = BTreeMap<i64, Vec<SeccompRule>>;

    fn condition(index: u8, op: SeccompCmpOp, value: u64) -> Result<SeccompCondition> {
        condition_with_len(index, SeccompCmpArgLen::Dword, op, value)
    }

    fn condition_with_len(
        index: u8,
        len: SeccompCmpArgLen,
        op: SeccompCmpOp,
        value: u64,
    ) -> Result<SeccompCondition> {
        Ok(SeccompCondition::new(index, len, op, value)?)
    }

    fn push_rule(rules: &mut Rules, syscall: i64, conditions: Vec<SeccompCondition>) -> Result<()> {
        rules
            .entry(syscall)
            .or_default()
            .push(SeccompRule::new(conditions)?);
        Ok(())
    }

    fn push_socket_rules(rules: &mut Rules) -> Result<()> {
        // Keep the syscall's type argument to stream/datagram sockets, with
        // only the common CLOEXEC/NONBLOCK flags accepted. Restrict protocols
        // too, so unusual ICMP/raw-like protocols do not slip through UDP.
        let type_flags = [
            0,
            libc::SOCK_CLOEXEC,
            libc::SOCK_NONBLOCK,
            libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
        ];

        for domain in [libc::AF_INET, libc::AF_INET6] {
            for (socket_type, protocol) in [
                (libc::SOCK_STREAM, libc::IPPROTO_TCP),
                (libc::SOCK_DGRAM, libc::IPPROTO_UDP),
            ] {
                for flags in type_flags {
                    push_rule(
                        rules,
                        libc::SYS_socket,
                        vec![
                            condition(0, SeccompCmpOp::Eq, domain as u64)?,
                            condition(1, SeccompCmpOp::Eq, (socket_type | flags) as u64)?,
                            condition(2, SeccompCmpOp::Eq, 0)?,
                        ],
                    )?;
                    push_rule(
                        rules,
                        libc::SYS_socket,
                        vec![
                            condition(0, SeccompCmpOp::Eq, domain as u64)?,
                            condition(1, SeccompCmpOp::Eq, (socket_type | flags) as u64)?,
                            condition(2, SeccompCmpOp::Eq, protocol as u64)?,
                        ],
                    )?;
                }
            }
        }

        // Tokio may use an AF_UNIX socket pair for its wakeup mechanism. It
        // cannot create an externally reachable socket, and raw/packet types
        // remain excluded.
        for socket_type in [libc::SOCK_STREAM, libc::SOCK_DGRAM] {
            for flags in type_flags {
                push_rule(
                    rules,
                    libc::SYS_socketpair,
                    vec![
                        condition(0, SeccompCmpOp::Eq, libc::AF_UNIX as u64)?,
                        condition(1, SeccompCmpOp::Eq, (socket_type | flags) as u64)?,
                        condition(2, SeccompCmpOp::Eq, 0)?,
                    ],
                )?;
            }
        }

        Ok(())
    }

    fn push_thread_clone_rule(rules: &mut Rules) -> Result<()> {
        // Legacy clone() is what the guest's musl pthread implementation uses.
        // Require the shared address space, file table, signal handlers, and
        // CLONE_THREAD bits, then reject every flag outside this known set.
        // In particular, process clone flags and an exit signal are not allowed.
        let required = (libc::CLONE_VM
            | libc::CLONE_FS
            | libc::CLONE_FILES
            | libc::CLONE_SIGHAND
            | libc::CLONE_THREAD) as u32;
        let optional = (libc::CLONE_SYSVSEM
            | libc::CLONE_SETTLS
            | libc::CLONE_PARENT_SETTID
            | libc::CLONE_CHILD_SETTID
            | libc::CLONE_CHILD_CLEARTID
            | libc::CLONE_DETACHED
            | libc::CLONE_IO) as u32;
        let allowed = required | optional;
        let unknown_mask = !(allowed | 0xff);

        push_rule(
            rules,
            libc::SYS_clone,
            vec![
                condition(0, SeccompCmpOp::MaskedEq(required as u64), required as u64)?,
                condition(0, SeccompCmpOp::MaskedEq(0xff), 0)?,
                condition(0, SeccompCmpOp::MaskedEq(unknown_mask as u64), 0)?,
                condition_with_len(
                    0,
                    SeccompCmpArgLen::Qword,
                    SeccompCmpOp::MaskedEq(0xffff_ffff_0000_0000),
                    0,
                )?,
            ],
        )
    }

    fn build_filter() -> Result<BpfProgram> {
        // This list reflects the observed musl Arti/Tokio startup and runtime
        // needs. Keep it narrow; add calls only after tracing the guest path.
        let allowed_syscalls: &[i64] = &[
            // Ext4 state and ordinary file I/O.
            libc::SYS_read,
            libc::SYS_write,
            libc::SYS_open,
            libc::SYS_openat,
            libc::SYS_close,
            libc::SYS_fstat,
            libc::SYS_newfstatat,
            libc::SYS_stat,
            libc::SYS_lstat,
            libc::SYS_lseek,
            libc::SYS_pread64,
            libc::SYS_preadv2,
            libc::SYS_pwritev2,
            libc::SYS_pwrite64,
            libc::SYS_utimensat,
            libc::SYS_sync,
            libc::SYS_writev,
            libc::SYS_readv,
            libc::SYS_statx,
            libc::SYS_fchmod,
            libc::SYS_chmod,
            libc::SYS_getgid,
            libc::SYS_getegid,
            libc::SYS_fsync,
            libc::SYS_fdatasync,
            libc::SYS_rename,
            libc::SYS_renameat,
            libc::SYS_unlink,
            libc::SYS_unlinkat,
            libc::SYS_mkdir,
            libc::SYS_mkdirat,
            libc::SYS_getdents64,
            libc::SYS_readlink,
            libc::SYS_readlinkat,
            libc::SYS_fcntl,
            libc::SYS_flock,
            libc::SYS_ftruncate,
            libc::SYS_dup,
            libc::SYS_dup2,
            libc::SYS_dup3,
            // Tokio polling and timers.
            libc::SYS_poll,
            libc::SYS_ppoll,
            libc::SYS_epoll_create1,
            libc::SYS_epoll_ctl,
            libc::SYS_epoll_pwait,
            libc::SYS_epoll_wait,
            libc::SYS_eventfd2,
            libc::SYS_timerfd_create,
            libc::SYS_timerfd_settime,
            libc::SYS_timerfd_gettime,
            libc::SYS_clock_gettime,
            libc::SYS_clock_nanosleep,
            libc::SYS_nanosleep,
            // Stream and datagram operations on sockets created above.
            libc::SYS_connect,
            libc::SYS_accept,
            libc::SYS_accept4,
            libc::SYS_bind,
            libc::SYS_listen,
            libc::SYS_sendto,
            libc::SYS_recvfrom,
            libc::SYS_sendmsg,
            libc::SYS_recvmsg,
            libc::SYS_sendmmsg,
            libc::SYS_recvmmsg,
            libc::SYS_shutdown,
            libc::SYS_setsockopt,
            libc::SYS_getsockopt,
            libc::SYS_getsockname,
            libc::SYS_getpeername,
            // Memory, musl thread support, and process/thread metadata.
            libc::SYS_brk,
            libc::SYS_mmap,
            libc::SYS_mremap,
            libc::SYS_munmap,
            libc::SYS_mprotect,
            libc::SYS_madvise,
            libc::SYS_futex,
            libc::SYS_set_robust_list,
            libc::SYS_set_tid_address,
            libc::SYS_rseq,
            libc::SYS_gettid,
            libc::SYS_getpid,
            libc::SYS_sched_yield,
            libc::SYS_sched_getaffinity,
            // Identity and entropy used by the runtime and crypto.
            libc::SYS_getrandom,
            libc::SYS_getuid,
            libc::SYS_geteuid,
            libc::SYS_getgroups,
            libc::SYS_getresuid,
            libc::SYS_getresgid,
            // Signal delivery and clean termination.
            libc::SYS_rt_sigaction,
            libc::SYS_rt_sigprocmask,
            libc::SYS_rt_sigreturn,
            libc::SYS_sigaltstack,
            libc::SYS_exit,
            libc::SYS_exit_group,
        ];

        let mut rules = BTreeMap::new();
        for &syscall in allowed_syscalls {
            rules.insert(syscall, Vec::new());
        }

        // Permit just the shutdown operation selected for this guest.
        push_rule(
            &mut rules,
            libc::SYS_reboot,
            vec![condition(
                2,
                SeccompCmpOp::Eq,
                super::SHUTDOWN_CMD as u32 as u64,
            )?],
        )?;
        push_socket_rules(&mut rules)?;
        push_thread_clone_rule(&mut rules)?;

        // Permit thread naming only; do not allow arbitrary prctl operations.
        for option in [libc::PR_SET_NAME, libc::PR_GET_NAME] {
            push_rule(
                &mut rules,
                libc::SYS_prctl,
                vec![condition(0, SeccompCmpOp::Eq, option as u64)?],
            )?;
        }

        let filter = SeccompFilter::new(
            rules,
            SeccompAction::KillThread,
            SeccompAction::Allow,
            TargetArch::x86_64,
        )?;
        Ok(filter.try_into()?)
    }

    /// Install the guest allowlist on all current and future threads.
    ///
    /// Run this after mounts, loopback setup, and secret reads, and before
    /// entering Tokio. `apply_filter_all_threads` sets no_new_privs and uses
    /// seccomp's TSYNC flag; denied syscalls terminate the calling thread.
    pub fn install_guest_seccomp() -> Result<()> {
        let filter = build_filter()?;
        seccompiler::apply_filter_all_threads(&filter)?;
        Ok(())
    }

    /// Verify the real filter action without constraining the caller.
    ///
    /// Call before starting Tokio or other threads. A pre-built filter is
    /// installed only in a forked child; the child attempts AF_PACKET/RAW and
    /// the parent requires waitpid to report SIGSYS.
    pub fn self_test() -> Result<()> {
        let filter = build_filter()?;
        // SAFETY: this is intended for the single-threaded smoke guest, before
        // Tokio starts. The child performs only seccomp setup, socket(), and
        // _exit(), and does not return into the Rust runtime.
        let pid = unsafe { libc::fork() };
        if pid < 0 {
            return Err(std::io::Error::last_os_error().into());
        }

        if pid == 0 {
            if seccompiler::apply_filter_all_threads(&filter).is_err() {
                unsafe { libc::_exit(127) };
            }
            unsafe {
                // The domain/type mismatch must be handled by the filter
                // before capability checks or the network stack can intervene.
                let _ = libc::socket(libc::AF_PACKET, libc::SOCK_RAW, 0);
                libc::_exit(0);
            }
        }

        let mut status = 0;
        loop {
            let waited = unsafe { libc::waitpid(pid, &mut status, 0) };
            if waited == pid {
                break;
            }
            if waited < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error.into());
            }
        }

        if libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGSYS {
            Ok(())
        } else if libc::WIFEXITED(status) {
            Err(anyhow!(
                "seccomp self-test child exited with status {} instead of SIGSYS",
                libc::WEXITSTATUS(status)
            ))
        } else {
            Err(anyhow!(
                "seccomp self-test child did not terminate from SIGSYS"
            ))
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use linux_x86_64::{install_guest_seccomp, self_test};

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub fn install_guest_seccomp() -> anyhow::Result<()> {
    anyhow::bail!("guest seccomp filter is implemented for Linux x86_64 only")
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub fn self_test() -> anyhow::Result<()> {
    anyhow::bail!("guest seccomp self-test is implemented for Linux x86_64 only")
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    #[test]
    fn packet_socket_is_killed_with_sigsys() {
        // This is a host-runnable test of the actual BPF filter. The filtered
        // child cannot install its filter in the test harness or parent.
        super::self_test().expect("AF_PACKET socket should trigger SIGSYS");
    }
}
