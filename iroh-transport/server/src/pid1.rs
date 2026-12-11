use anyhow::{bail, ensure, Context, Result};
use nix::libc;
use nix::mount::{mount, MsFlags};
use nix::unistd::{setgid, setgroups, setuid, Gid, Uid};
use std::fs::{self, File};
use std::net::{IpAddr, Ipv4Addr};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{symlink, FileTypeExt};
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

const NO_DATA: Option<&str> = None;
const BUSYBOX: &str = "/bin/busybox";
const MODULES: &str = "/etc/reader-modules";
const LEASE_READY: &str = "/run/ipv4-ready";

fn busybox(args: &[&str]) -> Result<()> {
    let status = Command::new(BUSYBOX).args(args).status()?;
    ensure!(status.success(), "BusyBox {} exited with {status}", args[0]);
    Ok(())
}

fn module_load(path: &str) -> Result<()> {
    let file = File::open(path)?;
    // The open file descriptor refers to a kernel module in the trusted initramfs.
    let result =
        unsafe { libc::syscall(libc::SYS_finit_module, file.as_raw_fd(), c"".as_ptr(), 0) };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EEXIST) {
            return Err(error.into());
        }
    }
    Ok(())
}

fn is_block_device(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.file_type().is_block_device())
}

fn mount_keys(flags: MsFlags) -> Result<()> {
    let opts = Some("trans=virtio,version=9p2000.L,cache=none");
    mount(Some("app-key"), "/var/lib/iroh", Some("9p"), flags, opts)
        .or_else(|_| {
            mount(
                Some("incus_app-key"),
                "/var/lib/iroh",
                Some("9p"),
                flags,
                opts,
            )
        })
        .context("mount read-only identity share (app-key or incus_app-key)")
}

fn verify_mount(target: &str, filesystem: &str) -> Result<()> {
    let mounts = fs::read_to_string("/proc/mounts")?;
    let read_only = mounts.lines().any(|line| {
        let columns: Vec<_> = line.split_whitespace().take(4).collect();
        matches!(columns.as_slice(), [_, point, kind, options]
            if *point == target && *kind == filesystem && options.split(',').any(|opt| opt == "ro"))
    });
    ensure!(read_only, "mount {target} must be read-only {filesystem}");
    Ok(())
}

fn ipv6_ready() -> bool {
    fs::read_to_string("/proc/net/ipv6_route").is_ok_and(|routes| {
        routes.lines().any(|route| {
            let mut columns = route.split_whitespace();
            let destination = columns.next();
            let prefix = columns.next();
            destination == Some("00000000000000000000000000000000")
                && prefix == Some("00")
                && columns.last() == Some("eth0")
        })
    })
}

fn resolver(servers: impl Iterator<Item = IpAddr>) -> Result<()> {
    let mut content: String = servers
        .take(3)
        .map(|ip| format!("nameserver {ip}\n"))
        .collect();
    if content.is_empty() {
        content.push_str("nameserver 9.9.9.9\nnameserver 2620:fe::fe\n");
    }
    fs::write("/run/resolv.new", content)?;
    fs::rename("/run/resolv.new", "/run/resolv.conf")?;
    Ok(())
}

pub fn initialize() -> Result<Child> {
    let restricted = MsFlags::MS_NOSUID | MsFlags::MS_NOEXEC | MsFlags::MS_NODEV;
    mount(Some("proc"), "/proc", Some("proc"), restricted, NO_DATA).context("mount proc")?;
    mount(Some("sysfs"), "/sys", Some("sysfs"), restricted, NO_DATA).context("mount sysfs")?;
    mount(
        Some("devtmpfs"),
        "/dev",
        Some("devtmpfs"),
        MsFlags::MS_NOSUID | MsFlags::MS_NOEXEC,
        NO_DATA,
    )
    .context("mount devtmpfs")?;
    mount(
        Some("tmpfs"),
        "/tmp",
        Some("tmpfs"),
        restricted,
        Some("mode=1777,size=16m"),
    )
    .context("mount temporary directory")?;
    mount(
        Some("tmpfs"),
        "/run",
        Some("tmpfs"),
        restricted,
        Some("mode=0755,size=4m"),
    )
    .context("mount volatile runtime state")?;
    for module in fs::read_to_string(MODULES)?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        module_load(module).with_context(|| format!("load {module}"))?;
    }

    let limit = Instant::now() + Duration::from_secs(2);
    while !is_block_device("/dev/vda") {
        ensure!(
            Instant::now() < limit,
            "read-only library disk /dev/vda did not appear"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let read_only = restricted | MsFlags::MS_RDONLY | MsFlags::MS_NOATIME;
    mount(
        Some("/dev/vda"),
        "/opt/app",
        Some("squashfs"),
        read_only,
        NO_DATA,
    )
    .context("mount /dev/vda on /opt/app")?;
    mount_keys(read_only)?;
    verify_mount("/opt/app", "squashfs")?;
    verify_mount("/var/lib/iroh", "9p")?;
    println!("PID 1 mounted /dev/vda and the identity share read-only");
    if is_block_device("/dev/vdb") {
        if let Err(error) = mount(
            Some("/dev/vdb"),
            "/opt/releases",
            Some("squashfs"),
            read_only,
            NO_DATA,
        )
        .context("mount update disk")
        .and_then(|_| verify_mount("/opt/releases", "squashfs"))
        {
            eprintln!("Reader update disk unavailable: {error:#}");
        } else {
            println!("PID 1 mounted /dev/vdb update disk read-only");
        }
    }

    let firewall = Command::new("/usr/sbin/nft")
        .args(["-f", "/etc/nftables.nft"])
        .status()
        .context("apply inbound firewall")?;
    ensure!(firewall.success(), "inbound firewall activation failed");
    println!("Default-drop inbound firewall active");
    for (setting, value) in [
        ("/proc/sys/net/ipv4/ip_forward", b"0"),
        ("/proc/sys/net/ipv6/conf/all/forwarding", b"0"),
        ("/proc/sys/net/ipv6/conf/eth0/accept_ra", b"1"),
        ("/proc/sys/net/ipv6/conf/eth0/autoconf", b"1"),
        ("/proc/sys/net/ipv6/conf/eth0/use_tempaddr", b"0"),
        ("/proc/sys/net/ipv6/conf/eth0/accept_redirects", b"0"),
    ] {
        fs::write(setting, value).with_context(|| format!("set {setting}"))?;
    }
    if fs::symlink_metadata("/etc/resolv.conf").is_err() {
        symlink("/run/resolv.conf", "/etc/resolv.conf")?;
    }
    ensure!(
        fs::read_link("/etc/resolv.conf")? == Path::new("/run/resolv.conf"),
        "unexpected DNS configuration path"
    );
    resolver(std::iter::empty())?;
    busybox(&["ip", "link", "set", "lo", "up"])?;
    busybox(&["ip", "link", "set", "eth0", "up"])?;
    let mut child = Command::new(BUSYBOX)
        .args([
            "udhcpc",
            "-i",
            "eth0",
            "-f",
            "-s",
            "/init",
            "-p",
            "/run/udhcpc.pid",
            "-t",
            "4",
            "-T",
            "2",
            "-O",
            "dns",
        ])
        .spawn()
        .context("start DHCP client")?;
    let deadline = Instant::now() + Duration::from_secs(12);
    while !Path::new(LEASE_READY).exists() && !ipv6_ready() {
        if let Some(status) = child.try_wait()? {
            bail!("DHCP client exited before network was ready ({status})");
        }
        ensure!(
            Instant::now() < deadline,
            "IPv4 DHCP and IPv6 router discovery timed out"
        );
        thread::sleep(Duration::from_millis(100));
    }
    println!("Guest network ready");
    Ok(child)
}

pub fn drop_privileges() -> Result<()> {
    setgroups(&[])?;
    setgid(Gid::from_raw(65534))?;
    setuid(Uid::from_raw(65534))?;
    // Disallow regaining privilege through exec after initializing the appliance.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

pub fn dhcp_event(event: &str) -> Result<()> {
    ensure!(
        Uid::effective().is_root() && std::env::var("interface")?.as_str() == "eth0",
        "invalid DHCP event"
    );
    match event {
        "bound" | "renew" => {
            let address: Ipv4Addr = std::env::var("ip")?.parse()?;
            let subnet: Ipv4Addr = std::env::var("subnet")?.parse()?;
            busybox(&[
                "ifconfig",
                "eth0",
                &address.to_string(),
                "netmask",
                &subnet.to_string(),
                "up",
            ])?;
            let routers = std::env::var("router").unwrap_or_default();
            if let Some(router) = routers
                .split_whitespace()
                .find_map(|value| value.parse::<Ipv4Addr>().ok())
            {
                busybox(&[
                    "ip",
                    "route",
                    "replace",
                    "default",
                    "via",
                    &router.to_string(),
                    "dev",
                    "eth0",
                ])?;
            }
            let dns = std::env::var("dns").unwrap_or_default();
            resolver(
                dns.split_whitespace()
                    .filter_map(|value| value.parse().ok()),
            )?;
            File::create(LEASE_READY)?;
        }
        "deconfig" => {
            if Path::new(LEASE_READY).exists() {
                busybox(&[
                    "ip", "-4", "addr", "flush", "dev", "eth0", "scope", "global",
                ])?;
                fs::remove_file(LEASE_READY)?;
                resolver(std::iter::empty())?;
            }
        }
        _ => (),
    }
    Ok(())
}
