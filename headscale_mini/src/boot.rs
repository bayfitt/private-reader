//! Small Linux PID 1 setup for the QEMU microvm.
//!
//! This intentionally uses the Rust process as init: there is no shell,
//! `mount`, `ip`, `modprobe`, or other helper in the initramfs.

use anyhow::{bail, Context, Result};
use std::ffi::{CStr, CString};
use std::fs::{self, OpenOptions};
use std::io;
use std::net::Ipv4Addr;
use std::os::fd::AsRawFd;
use std::os::raw::{c_char, c_short};
use std::path::Path;
use std::thread;
use std::time::Duration;

const STATE_MOUNT: &str = "/state";
const DEFAULT_STATE_DEVICE: &str = "/dev/vda";
const DEVICE_WAIT: Duration = Duration::from_millis(100);
const DEVICE_WAIT_ATTEMPTS: usize = 50;

#[repr(C)]
union IfReqData {
    address: libc::sockaddr,
    flags: c_short,
    padding: [u8; 24],
}

#[repr(C)]
struct IfReq {
    name: [c_char; libc::IFNAMSIZ],
    data: IfReqData,
}

/// Set up the mounts and kernel interfaces required before starting the app.
///
/// Called by `main` only when the process is PID 1. The command-line keys are
/// deliberately small and can be supplied in QEMU's `-append` string:
///
/// * `hsm.state=/dev/vda` (defaults to `/dev/vda`)
/// * `hsm.iface=eth0 hsm.ip=10.0.2.15 hsm.netmask=255.255.255.0`
/// * `hsm.gateway=10.0.2.2 hsm.dns=10.0.2.3`
/// * `hsm.sync_iface=eth1 hsm.sync_ip=192.0.2.2 hsm.sync_netmask=255.255.255.0`
pub fn init() -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("PID 1 setup requires root privileges");
    }

    mount_fs(None, "/dev", "devtmpfs", libc::MS_NOSUID, "mode=0755")
        .context("mount devtmpfs at /dev")?;
    redirect_stdio_to_console();
    mount_fs(
        Some("proc"),
        "/proc",
        "proc",
        libc::MS_NOSUID | libc::MS_NOEXEC | libc::MS_NODEV,
        "",
    )
    .context("mount proc at /proc")?;
    mount_fs(
        Some("sysfs"),
        "/sys",
        "sysfs",
        libc::MS_NOSUID | libc::MS_NOEXEC | libc::MS_NODEV,
        "",
    )
    .context("mount sysfs at /sys")?;
    mount_fs(
        Some("tmpfs"),
        "/run",
        "tmpfs",
        libc::MS_NOSUID | libc::MS_NODEV,
        "mode=0755,size=16m",
    )
    .context("mount tmpfs at /run")?;
    mount_fs(
        Some("tmpfs"),
        "/tmp",
        "tmpfs",
        libc::MS_NOSUID | libc::MS_NODEV,
        "mode=1777,size=16m",
    )
    .context("mount tmpfs at /tmp")?;

    fs::create_dir_all("/dev/pts").context("create /dev/pts")?;
    mount_fs(
        Some("devpts"),
        "/dev/pts",
        "devpts",
        libc::MS_NOSUID | libc::MS_NOEXEC,
        "mode=0620,ptmxmode=0666",
    )
    .context("mount devpts at /dev/pts")?;
    fs::create_dir_all(STATE_MOUNT).context("create /state")?;

    load_kernel_modules().context("load packaged kernel modules")?;
    let cmdline = fs::read_to_string("/proc/cmdline").context("read kernel command line")?;
    let config = BootConfig::from_cmdline(&cmdline)?;

    wait_for_device(&config.state_device)?;
    if cmdline.split_ascii_whitespace().any(|x| x == "hsm.raw=1") {
        let smoke = cmdline.split_ascii_whitespace().any(|x| {
            x == "hsm.smoke=1" || (cfg!(feature = "arti-probe") && x == "hsm.arti_probe=1")
        });
        crate::raw::attach(&config.state_device, smoke)?;
    } else {
        let state_source =
            CString::new(config.state_device.as_str()).context("state device contains NUL")?;
        let state_target = CString::new(STATE_MOUNT).expect("constant path");
        let state_type = CString::new("ext4").expect("constant filesystem name");
        let state_options = CString::new("errors=remount-ro").expect("constant mount options");
        let state_flags = (libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOATIME) as libc::c_ulong;
        let state_result = unsafe {
            libc::mount(
                state_source.as_ptr(),
                state_target.as_ptr(),
                state_type.as_ptr(),
                state_flags,
                state_options.as_ptr().cast(),
            )
        };
        if state_result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EBUSY) || !mounted_as(STATE_MOUNT, "ext4") {
                return Err(error).with_context(|| {
                    format!(
                        "mount ext4 state device {} at {STATE_MOUNT}",
                        config.state_device
                    )
                });
            }
        }
    }
    if cfg!(feature = "asterinas") {
        // The pinned Asterinas initializes lo before PID 1. Its socket ABI
        // provides read-only interface queries, not SIOCSIFFLAGS.
        std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).context("verify Asterinas loopback")?;
        if config.sync_network.is_some() {
            bail!("Asterinas supports only one virtio interface");
        }
        if let Some(network) = config.primary_network.as_ref() {
            if network.iface != "eth0"
                || network.address != Ipv4Addr::new(10, 0, 2, 15)
                || network.netmask != Ipv4Addr::new(255, 255, 255, 0)
                || network
                    .gateway
                    .is_some_and(|ip| ip != Ipv4Addr::new(10, 0, 2, 2))
            {
                bail!("requested network differs from the pinned Asterinas configuration");
            }
            std::net::UdpSocket::bind((network.address, 0))
                .context("verify Asterinas eth0 address")?;
        }
    } else {
        configure_loopback().context("configure loopback")?;
        if let Some(network) = config.primary_network.as_ref() {
            configure_network(network).context("configure primary management network")?;
        }
        if let Some(network) = config.sync_network.as_ref() {
            configure_network(network).context("configure sync management network")?;
        }
    }
    if !config.dns.is_empty() {
        write_resolver_config(&config.dns)?;
    }

    eprintln!(
        "headscale_mini: PID 1 setup complete; initialized {STATE_MOUNT} from {}",
        config.state_device
    );
    Ok(())
}

#[derive(Debug)]
struct NetworkConfig {
    iface: String,
    address: Ipv4Addr,
    netmask: Ipv4Addr,
    gateway: Option<Ipv4Addr>,
}

#[derive(Debug)]
struct BootConfig {
    state_device: String,
    primary_network: Option<NetworkConfig>,
    sync_network: Option<NetworkConfig>,
    dns: Vec<Ipv4Addr>,
}

impl BootConfig {
    fn from_cmdline(cmdline: &str) -> Result<Self> {
        let mut values = std::collections::BTreeMap::new();
        for word in cmdline.split_ascii_whitespace() {
            if let Some((key, value)) = word.split_once('=') {
                if let Some(key) = key.strip_prefix("hsm.") {
                    values.insert(key, value);
                }
            }
        }

        let state_device = values
            .get("state")
            .copied()
            .unwrap_or(DEFAULT_STATE_DEVICE)
            .to_owned();
        if !state_device.starts_with("/dev/") || state_device.contains("..") {
            bail!("hsm.state must be a path under /dev");
        }

        let primary_network = parse_network(
            "primary",
            values.get("iface").copied().unwrap_or("eth0"),
            values.get("ip").copied(),
            values.get("netmask").copied(),
            values.get("gateway").copied(),
        )?;
        let sync_network = parse_network(
            "sync",
            values.get("sync_iface").copied().unwrap_or("eth1"),
            values.get("sync_ip").copied(),
            values.get("sync_netmask").copied(),
            None,
        )?;
        let dns = values
            .get("dns")
            .map(|value| {
                value
                    .split(',')
                    .map(|address| {
                        address
                            .parse::<Ipv4Addr>()
                            .with_context(|| format!("invalid IPv4 address in hsm.dns: {address}"))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();

        Ok(Self {
            state_device,
            primary_network,
            sync_network,
            dns,
        })
    }
}

fn parse_network(
    label: &str,
    iface: &str,
    address: Option<&str>,
    netmask: Option<&str>,
    gateway: Option<&str>,
) -> Result<Option<NetworkConfig>> {
    let Some(address) = address else {
        if gateway.is_some() {
            bail!("hsm.{label} gateway requires an hsm.{label} IP address");
        }
        return Ok(None);
    };

    validate_iface(iface)?;
    let address = address
        .parse::<Ipv4Addr>()
        .with_context(|| format!("invalid IPv4 address for {label} interface: {address}"))?;
    let netmask = netmask.unwrap_or("255.255.255.0");
    let netmask = netmask
        .parse::<Ipv4Addr>()
        .with_context(|| format!("invalid IPv4 netmask for {label} interface: {netmask}"))?;
    let gateway = gateway
        .map(|value| {
            value
                .parse::<Ipv4Addr>()
                .with_context(|| format!("invalid IPv4 gateway for {label} interface: {value}"))
        })
        .transpose()?;

    Ok(Some(NetworkConfig {
        iface: iface.to_owned(),
        address,
        netmask,
        gateway,
    }))
}

fn validate_iface(name: &str) -> Result<()> {
    if name.is_empty() || name.len() >= libc::IFNAMSIZ || !name.is_ascii() || name.contains('/') {
        bail!("invalid interface name: {name:?}");
    }
    Ok(())
}

fn mount_fs(
    source: Option<&str>,
    target: &str,
    kind: &str,
    flags: libc::c_ulong,
    options: &str,
) -> Result<()> {
    fs::create_dir_all(target).with_context(|| format!("create mountpoint {target}"))?;
    let source = source
        .map(CString::new)
        .transpose()
        .context("mount source contains NUL")?;
    let target_c = CString::new(target).context("mount target contains NUL")?;
    let kind_c = CString::new(kind).context("filesystem name contains NUL")?;
    let options_c = CString::new(options).context("mount options contain NUL")?;
    let result = unsafe {
        libc::mount(
            source
                .as_ref()
                .map_or(std::ptr::null(), |source| source.as_ptr()),
            target_c.as_ptr(),
            kind_c.as_ptr(),
            flags,
            if options.is_empty() {
                std::ptr::null()
            } else {
                options_c.as_ptr().cast()
            },
        )
    };
    if result != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EBUSY) {
            return Ok(());
        }
        return Err(error).with_context(|| format!("mount {kind} at {target}"));
    }
    Ok(())
}

fn mounted_as(target: &str, expected_kind: &str) -> bool {
    fs::read_to_string("/proc/mounts")
        .ok()
        .map(|mounts| {
            mounts.lines().any(|line| {
                let mut fields = line.split_ascii_whitespace();
                fields.next();
                fields.next() == Some(target) && fields.next() == Some(expected_kind)
            })
        })
        .unwrap_or(false)
}

fn wait_for_device(path: &str) -> Result<()> {
    for _ in 0..DEVICE_WAIT_ATTEMPTS {
        if Path::new(path).exists() {
            return Ok(());
        }
        thread::sleep(DEVICE_WAIT);
    }
    bail!("state device {path} did not appear after kernel modules were loaded");
}

fn load_kernel_modules() -> Result<()> {
    let manifest = Path::new("/modules/load-order");
    if !manifest.exists() {
        eprintln!("headscale_mini: no module manifest; using built-in kernel drivers");
        return Ok(());
    }

    if let Ok(expected) = fs::read_to_string("/modules/kernel-release") {
        let expected = expected.trim();
        let actual = kernel_release()?;
        if expected != actual {
            bail!("initramfs modules target kernel {expected}, running kernel is {actual}");
        }
    }

    for module in fs::read_to_string(manifest)
        .context("read module load-order manifest")?
        .lines()
        .map(str::trim)
        .filter(|module| !module.is_empty())
    {
        if !module
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            bail!("invalid module name in manifest: {module:?}");
        }
        let path = format!("/modules/{module}.ko");
        let file = OpenOptions::new()
            .read(true)
            .open(&path)
            .with_context(|| format!("open kernel module {module}"))?;
        let empty_parameters = b"\0";
        let result = unsafe {
            libc::syscall(
                libc::SYS_finit_module,
                file.as_raw_fd(),
                empty_parameters.as_ptr().cast::<c_char>(),
                0u32,
            )
        };
        if result == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EEXIST) {
                return Err(error).with_context(|| format!("load kernel module {module}"));
            }
        }
    }
    Ok(())
}

fn kernel_release() -> Result<String> {
    let mut uts = std::mem::MaybeUninit::<libc::utsname>::zeroed();
    if unsafe { libc::uname(uts.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error()).context("read kernel release");
    }
    let uts = unsafe { uts.assume_init() };
    Ok(unsafe { CStr::from_ptr(uts.release.as_ptr()) }
        .to_string_lossy()
        .into_owned())
}

fn redirect_stdio_to_console() {
    let console = CString::new("/dev/console").expect("constant path");
    let fd = unsafe { libc::open(console.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return;
    }
    for target in 0..=2 {
        unsafe { libc::dup2(fd, target) };
    }
    if fd > 2 {
        unsafe { libc::close(fd) };
    }
}

fn configure_loopback() -> Result<()> {
    configure_interface("lo", Ipv4Addr::LOCALHOST, Ipv4Addr::new(255, 0, 0, 0), None)
}

fn configure_network(network: &NetworkConfig) -> Result<()> {
    configure_interface(
        &network.iface,
        network.address,
        network.netmask,
        network.gateway,
    )?;
    eprintln!(
        "headscale_mini: configured {} as {}",
        network.iface, network.address
    );
    Ok(())
}

fn configure_interface(
    name: &str,
    address: Ipv4Addr,
    netmask: Ipv4Addr,
    gateway: Option<Ipv4Addr>,
) -> Result<()> {
    validate_iface(name)?;
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error()).context("open IPv4 control socket");
    }
    let result = configure_interface_fd(fd, name, address, netmask, gateway);
    unsafe { libc::close(fd) };
    result
}

fn configure_interface_fd(
    fd: libc::c_int,
    name: &str,
    address: Ipv4Addr,
    netmask: Ipv4Addr,
    gateway: Option<Ipv4Addr>,
) -> Result<()> {
    let mut request = ifreq(name)?;
    if unsafe { libc::ioctl(fd, libc::SIOCGIFFLAGS as _, &mut request) } != 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("read flags for {name}"));
    }
    let flags = unsafe { request.data.flags } | libc::IFF_UP as c_short;
    request.data = IfReqData { flags };
    if unsafe { libc::ioctl(fd, libc::SIOCSIFFLAGS as _, &mut request) } != 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("bring {name} up"));
    }

    let mut request = ifreq(name)?;
    request.data = IfReqData {
        address: sockaddr_for(address),
    };
    if unsafe { libc::ioctl(fd, libc::SIOCSIFADDR as _, &mut request) } != 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("set address on {name}"));
    }

    let mut request = ifreq(name)?;
    request.data = IfReqData {
        address: sockaddr_for(netmask),
    };
    if unsafe { libc::ioctl(fd, libc::SIOCSIFNETMASK as _, &mut request) } != 0 {
        return Err(io::Error::last_os_error()).with_context(|| format!("set netmask on {name}"));
    }

    if let Some(gateway) = gateway {
        add_default_route(fd, name, gateway)?;
    }
    Ok(())
}

fn ifreq(name: &str) -> Result<IfReq> {
    validate_iface(name)?;
    let mut request = IfReq {
        name: [0; libc::IFNAMSIZ],
        data: IfReqData { padding: [0; 24] },
    };
    for (slot, byte) in request.name.iter_mut().zip(name.bytes()) {
        *slot = byte as c_char;
    }
    Ok(request)
}

fn sockaddr_for(address: Ipv4Addr) -> libc::sockaddr {
    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: 0,
        sin_addr: libc::in_addr {
            s_addr: u32::from_ne_bytes(address.octets()),
        },
        sin_zero: [0; 8],
    };
    unsafe { std::mem::transmute(address) }
}

fn add_default_route(fd: libc::c_int, iface: &str, gateway: Ipv4Addr) -> Result<()> {
    let iface = CString::new(iface).expect("validated interface name");
    let mut route = unsafe { std::mem::zeroed::<libc::rtentry>() };
    route.rt_dst = sockaddr_for(Ipv4Addr::UNSPECIFIED);
    route.rt_gateway = sockaddr_for(gateway);
    route.rt_genmask = sockaddr_for(Ipv4Addr::UNSPECIFIED);
    route.rt_flags = (libc::RTF_UP | libc::RTF_GATEWAY) as libc::c_ushort;
    route.rt_dev = iface.as_ptr().cast_mut();
    if unsafe { libc::ioctl(fd, libc::SIOCADDRT as _, &mut route) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EEXIST) {
            return Err(error).context("add default IPv4 route");
        }
    }
    Ok(())
}

fn write_resolver_config(dns: &[Ipv4Addr]) -> Result<()> {
    fs::create_dir_all("/etc").context("create /etc")?;
    let mut contents = String::new();
    for address in dns {
        contents.push_str("nameserver ");
        contents.push_str(&address.to_string());
        contents.push('\n');
    }
    fs::write("/etc/resolv.conf", contents).context("write /etc/resolv.conf")
}
