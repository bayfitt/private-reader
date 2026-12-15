//! Disposable PID 1 for Linux and Asterinas. No network or disk required.
#[path = "../../../src/sandbox.rs"]
mod sandbox;

use seccompiler::{SeccompAction, SeccompFilter, TargetArch};
use std::{
    collections::BTreeMap,
    sync::{Arc, Barrier},
};

fn check_errno() {
    // SAFETY: getppid takes no arguments.
    assert_eq!(unsafe { libc::syscall(libc::SYS_getppid) }, -1);
    assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(77));
}

fn wait(child: libc::pid_t) {
    let mut status = 0;
    // SAFETY: status is writable and the PID belongs to this test.
    assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
    assert!(
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
        "wait status {status}"
    );
}

// Distinguish a process kill from a filter that stops only its caller.
fn kill_process() {
    // SAFETY: the parent has not started any threads.
    let child = unsafe { libc::fork() };
    assert!(child >= 0);
    if child == 0 {
        let filter: seccompiler::BpfProgram = SeccompFilter::new(
            BTreeMap::from([(libc::SYS_getppid, vec![])]),
            SeccompAction::Allow,
            SeccompAction::KillProcess,
            TargetArch::x86_64,
        )
        .unwrap()
        .try_into()
        .unwrap();
        let worker = std::thread::spawn(move || {
            seccompiler::apply_filter(&filter).unwrap();
            // SAFETY: no arguments. The entire test child should die here.
            unsafe { libc::syscall(libc::SYS_getppid) };
        });
        // If the worker alone dies, terminate with a non-signal failure.
        for _ in 0..100 {
            if worker.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        unsafe { libc::_exit(78) };
    }
    let mut status = 0;
    // SAFETY: the child is ours and status is writable.
    assert_eq!(unsafe { libc::waitpid(child, &mut status, 0) }, child);
    assert!(
        libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGSYS,
        "KILL_PROCESS wait status {status}"
    );
}

fn divergent_sibling() {
    // The new thread branches from the process's common filter. A later
    // TSYNC from this thread's parent must report its TID and change no one.
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    let done = Arc::new(Barrier::new(2));
    let other = done.clone();
    let worker = std::thread::spawn(move || {
        let filter: seccompiler::BpfProgram = SeccompFilter::new(
            BTreeMap::from([(libc::SYS_getppid, vec![])]),
            SeccompAction::Allow,
            SeccompAction::Errno(78),
            TargetArch::x86_64,
        )
        .unwrap()
        .try_into()
        .unwrap();
        seccompiler::apply_filter(&filter).unwrap();
        // SAFETY: gettid and getppid have no pointer arguments.
        send.send(unsafe { libc::syscall(libc::SYS_gettid) })
            .unwrap();
        other.wait();
        assert_eq!(unsafe { libc::syscall(libc::SYS_getppid) }, -1);
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(78));
    });
    let tid = recv.recv().unwrap();
    let mut new_filter: seccompiler::BpfProgram = SeccompFilter::new(
        BTreeMap::from([(libc::SYS_getppid, vec![])]),
        SeccompAction::Allow,
        SeccompAction::Errno(79),
        TargetArch::x86_64,
    )
    .unwrap()
    .try_into()
    .unwrap();
    let fprog = libc::sock_fprog {
        len: new_filter.len().try_into().unwrap(),
        filter: new_filter.as_mut_ptr().cast(),
    };
    // SAFETY: fprog references a populated filter for the entire syscall.
    let result = unsafe { libc::syscall(libc::SYS_seccomp, 1, 1, &fprog) };
    done.wait();
    worker.join().unwrap();
    assert_eq!(result, tid);
    check_errno();
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("inherited") {
        check_errno();
        return;
    }
    eprintln!("reader-probe: start");
    sandbox::self_test().expect("AF_PACKET must die from SIGSYS");
    eprintln!("reader-probe: KILL_THREAD AF_PACKET SIGSYS ok");
    kill_process();
    eprintln!("reader-probe: KILL_PROCESS from sibling SIGSYS ok");
    // SAFETY: single-threaded child exercises the broker's exact filter.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        sandbox::install_guest_seccomp().unwrap();
        // SAFETY: no user pointers. The file descriptors die with the child.
        unsafe {
            let ep = libc::epoll_create1(0);
            let s = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            libc::_exit(if ep >= 0 && s >= 0 { 0 } else { 55 });
        }
    }
    wait(pid);
    eprintln!("reader-probe: allowed epoll and AF_INET ok");
    let simple = libc::sock_filter {
        code: 6,
        jt: 0,
        jf: 0,
        k: 0x7fff0000,
    };
    let mut insns = [simple, simple];
    let mut program = libc::sock_fprog {
        len: 2,
        filter: insns.as_mut_ptr(),
    };
    // SAFETY: sock_fprog and the referenced instructions stay alive throughout.
    unsafe {
        if libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 0 {
            let rc = libc::syscall(libc::SYS_seccomp, 1, 0, &program);
            #[cfg(feature = "asterinas")]
            assert_eq!(rc, -1);
            // Privileged Linux can install a filter without setting NNP.
            if rc != 0 {
                assert_eq!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::EACCES)
                );
                eprintln!("reader-probe: missing NNP rejected");
            }
        }
        assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
        for (code, k) in [(5, u32::MAX), (5, 2), (0x34, 0), (0x20, 64)] {
            insns[0] = libc::sock_filter {
                code,
                jt: 0,
                jf: 0,
                k,
            };
            std::hint::black_box(&insns);
            assert_eq!(libc::syscall(libc::SYS_seccomp, 1, 0, &program), -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::EINVAL)
            );
        }
        program.len = 4097;
        assert_eq!(libc::syscall(libc::SYS_seccomp, 1, 0, &program), -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EINVAL)
        );
        program.len = 1;
        program.filter = insns.as_mut_ptr().add(1);
        assert_eq!(libc::prctl(libc::PR_SET_SECCOMP, 2, &program, 0, 0), 0);
        assert_eq!(libc::prctl(libc::PR_GET_SECCOMP, 0, 0, 0, 0), 2);
    }
    eprintln!("reader-probe: invalid BPF EINVAL and prctl ok");
    let fence = Arc::new(Barrier::new(2));
    let other = fence.clone();
    let thread = std::thread::spawn(move || {
        other.wait();
        other.wait();
        check_errno()
    });
    fence.wait();
    let prog: seccompiler::BpfProgram = SeccompFilter::new(
        BTreeMap::from([(libc::SYS_getppid, vec![])]),
        SeccompAction::Allow,
        SeccompAction::Errno(77),
        TargetArch::x86_64,
    )
    .unwrap()
    .try_into()
    .unwrap();
    seccompiler::apply_filter_all_threads(&prog).unwrap();
    fence.wait();
    thread.join().unwrap();
    check_errno();
    std::thread::spawn(check_errno).join().unwrap();
    eprintln!("reader-probe: TSYNC and clone ok");
    divergent_sibling();
    eprintln!("reader-probe: divergent TSYNC rejected without partial install");
    let exe = std::env::args().next().unwrap();
    let path = std::ffi::CString::new(if std::process::id() == 1 {
        "/init".to_owned()
    } else {
        exe
    })
    .unwrap();
    // SAFETY: joined the threads, argv and path live until exec returns.
    unsafe {
        let child = libc::fork();
        assert!(child >= 0);
        if child == 0 {
            check_errno();
            libc::execl(
                path.as_ptr(),
                path.as_ptr(),
                c"inherited".as_ptr(),
                std::ptr::null::<libc::c_char>(),
            );
            libc::_exit(77);
        }
        wait(child);
    }
    eprintln!("reader-probe: fork and exec ok");
    eprintln!("reader-probe: PASS");
    if std::process::id() == 1 {
        #[cfg(feature = "asterinas")]
        // SAFETY: this branch only runs in the disposable PID 1 fixture.
        unsafe {
            libc::reboot(sandbox::SHUTDOWN_CMD);
        }
        loop {
            std::thread::park();
        }
    }
}
