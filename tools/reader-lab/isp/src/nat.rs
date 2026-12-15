use anyhow::{bail, ensure, Context, Result};
use std::{
    ffi::{CStr, CString},
    fs::{self, File},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
};

const TABLE: &str = "reader_isp";
const STUN_ONE: &str = "162.159.207.0";
const STUN_TWO: &str = "192.0.2.5";

#[derive(Clone, Copy)]
struct Router {
    lan_ip: &'static str,
    wan_ip: &'static str,
    peer_ip: &'static str,
}

fn router(side: &str) -> Result<Router> {
    match side {
        "a" => Ok(Router {
            lan_ip: "10.77.0.2",
            wan_ip: "203.0.113.2",
            peer_ip: "198.51.100.1",
        }),
        "b" => Ok(Router {
            lan_ip: "10.76.0.2",
            wan_ip: "198.51.100.1",
            peer_ip: "203.0.113.2",
        }),
        _ => bail!("unknown ISP side {side:?}; expected \"a\" or \"b\""),
    }
}

/// Build an atomic, whole-table replacement for one disposable ISP namespace.
///
/// `epoch` is a nonzero conntrack zone. Advancing it makes existing conntrack
/// entries invisible to packets handled by the replacement rules.
pub fn rules(side: &str, mode: &str, epoch: u16) -> Result<String> {
    let router = router(side)?;
    ensure!(epoch != 0, "conntrack epoch must be nonzero");
    ensure!(
        matches!(
            mode,
            "direct_eim" | "strict_sym" | "udp_block" | "public_hub"
        ),
        "unknown NAT mode {mode:?}"
    );

    let mut script = format!("destroy table ip {TABLE}\nadd table ip {TABLE}\n");
    for counter in [
        "peer_attempts",
        "peer_forwarded",
        "peer_dropped",
        "stun_sent",
        "stun_received",
        "stun_dropped",
    ] {
        script.push_str(&format!("add counter ip {TABLE} {counter}\n"));
    }

    script.push_str(&format!(
        "add chain ip {TABLE} prerouting_raw {{ type filter hook prerouting priority raw; policy accept; }}\n\
         add chain ip {TABLE} prerouting_nat {{ type nat hook prerouting priority dstnat; policy accept; }}\n\
         add chain ip {TABLE} input {{ type filter hook input priority filter; policy accept; }}\n\
         add chain ip {TABLE} forward {{ type filter hook forward priority filter; policy drop; }}\n\
         add chain ip {TABLE} postrouting_nat {{ type nat hook postrouting priority srcnat; policy accept; }}\n\
         add rule ip {TABLE} prerouting_raw iifname {{ \"lan0\", \"wan0\" }} ct zone set {epoch}\n\
         add rule ip {TABLE} input ct state established,related accept\n\
         add rule ip {TABLE} input iifname \"wan0\" ip saddr {} ip daddr {} meta l4proto udp counter name peer_attempts counter name peer_dropped drop\n",
        router.peer_ip, router.wan_ip
    ));

    if mode == "public_hub" && side == "b" {
        // The positive-control port forward is limited to the other fake ISP.
        script.push_str(&format!(
            "add rule ip {TABLE} prerouting_nat iifname \"wan0\" ip saddr {} ip daddr {} udp dport 51820 dnat to {}:51820\n",
            router.peer_ip, router.wan_ip, router.lan_ip
        ));
    }

    // Count and admit replies from the two configured STUN endpoints. The
    // ingress and egress interface checks keep STUN on the private WAN path.
    for stun in [STUN_ONE, STUN_TWO] {
        script.push_str(&format!(
            "add rule ip {TABLE} forward iifname \"wan0\" oifname \"lan0\" ip saddr {stun} udp sport 3478 ct state established,related counter name stun_received accept\n"
        ));
    }
    for stun in [STUN_ONE, STUN_TWO] {
        script.push_str(&format!(
            "add rule ip {TABLE} forward iifname \"wan0\" oifname \"lan0\" ip saddr {stun} udp sport 3478 counter name stun_dropped drop\n"
        ));
    }

    if mode == "udp_block" {
        script.push_str(&format!(
            "add rule ip {TABLE} forward iifname \"wan0\" oifname \"lan0\" ip saddr {} meta l4proto udp counter name peer_dropped drop\n\
             add rule ip {TABLE} forward iifname \"lan0\" oifname \"wan0\" ip daddr {} meta l4proto udp counter name peer_attempts counter name peer_dropped drop\n",
            router.peer_ip, router.peer_ip
        ));
    } else {
        // Direct EIM and strict symmetric filtering both admit only the exact
        // conntrack reply tuple. Strict mode differs in its destination-specific
        // external source-port pools below.
        script.push_str(&format!(
            "add rule ip {TABLE} forward iifname \"wan0\" oifname \"lan0\" ip saddr {} meta l4proto udp ct state established,related counter name peer_forwarded accept\n",
            router.peer_ip
        ));
        if mode == "public_hub" && side == "b" {
            script.push_str(&format!(
                "add rule ip {TABLE} forward iifname \"wan0\" oifname \"lan0\" ip saddr {} ip daddr {} udp dport 51820 ct status dnat counter name peer_forwarded accept\n",
                router.peer_ip, router.lan_ip
            ));
        }
        script.push_str(&format!(
            "add rule ip {TABLE} forward iifname \"wan0\" oifname \"lan0\" ip saddr {} meta l4proto udp counter name peer_dropped drop\n\
             add rule ip {TABLE} forward iifname \"lan0\" oifname \"wan0\" ip daddr {} meta l4proto udp counter name peer_attempts counter name peer_forwarded accept\n",
            router.peer_ip, router.peer_ip
        ));
    }

    // A STUN request routed anywhere except the fake WAN is intentionally
    // rejected; replies above are admitted only as established conntrack flows.
    for stun in [STUN_ONE, STUN_TWO] {
        script.push_str(&format!(
            "add rule ip {TABLE} forward iifname \"lan0\" ip daddr {stun} udp dport 3478 oifname != \"wan0\" counter name stun_dropped drop\n"
        ));
    }
    for stun in [STUN_ONE, STUN_TWO] {
        script.push_str(&format!(
            "add rule ip {TABLE} forward iifname \"lan0\" oifname \"wan0\" ip daddr {stun} udp dport 3478 counter name stun_sent accept\n"
        ));
    }

    // Keep ordinary routed connectivity while refusing unsolicited WAN-to-LAN
    // traffic by the forward chain's default-drop policy.
    script.push_str(&format!(
        "add rule ip {TABLE} forward ct state established,related accept\n\
         add rule ip {TABLE} forward iifname \"lan0\" oifname \"wan0\" accept\n"
    ));

    if mode == "strict_sym" {
        let (stun_one_range, stun_two_range, peer_range) = match side {
            "a" => ("40000-40999", "41000-41999", "42000-42999"),
            "b" => ("43000-43999", "44000-44999", "45000-45999"),
            _ => unreachable!("router validated above"),
        };
        script.push_str(&format!(
            "add rule ip {TABLE} postrouting_nat iifname \"lan0\" oifname \"wan0\" ip daddr {STUN_ONE} udp dport 3478 snat to {}:{stun_one_range}\n\
             add rule ip {TABLE} postrouting_nat iifname \"lan0\" oifname \"wan0\" ip daddr {STUN_TWO} udp dport 3478 snat to {}:{stun_two_range}\n\
             add rule ip {TABLE} postrouting_nat iifname \"lan0\" oifname \"wan0\" ip daddr {} meta l4proto udp snat to {}:{peer_range}\n",
            router.wan_ip, router.wan_ip, router.peer_ip, router.wan_ip
        ));
    }
    script.push_str(&format!(
        "add rule ip {TABLE} postrouting_nat iifname \"lan0\" oifname \"wan0\" snat to {}\n",
        router.wan_ip
    ));

    Ok(script)
}

const NS_GET_USERNS: libc::c_ulong = 0xb701;

fn require_isolated_thread_namespace() -> Result<()> {
    ensure!(
        unsafe { libc::geteuid() } == 0,
        "nftables apply requires effective UID 0 inside a mapped user namespace"
    );

    let uid_map =
        fs::read_to_string("/proc/thread-self/uid_map").context("read current thread uid_map")?;
    let maps_root_to_nonzero = uid_map.lines().any(|line| {
        let mut fields = line.split_whitespace();
        let Some(inside) = fields.next().and_then(|v| v.parse::<u64>().ok()) else {
            return false;
        };
        let Some(outside) = fields.next().and_then(|v| v.parse::<u64>().ok()) else {
            return false;
        };
        let Some(length) = fields.next().and_then(|v| v.parse::<u64>().ok()) else {
            return false;
        };
        inside == 0 && outside != 0 && length != 0
    });
    ensure!(
        maps_root_to_nonzero,
        "refusing nftables apply: current thread uid_map does not map UID 0 to a nonzero host UID"
    );

    let netns =
        File::open("/proc/thread-self/ns/net").context("open current thread net namespace")?;
    // NS_GET_USERNS returns a new fd for the user namespace that owns the
    // network namespace. Requiring that owner to be this mapped user namespace
    // proves this is not the host's initial network namespace.
    let owner_fd = unsafe { libc::ioctl(netns.as_raw_fd(), NS_GET_USERNS) };
    ensure!(
        owner_fd >= 0,
        "cannot establish the owner of the current network namespace: {}",
        std::io::Error::last_os_error()
    );
    let owner = unsafe { File::from_raw_fd(owner_fd) };
    let owner_meta = owner.metadata().context("stat network namespace owner")?;
    let current_userns_meta =
        fs::metadata("/proc/thread-self/ns/user").context("stat current thread user namespace")?;
    ensure!(
        owner_meta.dev() == current_userns_meta.dev()
            && owner_meta.ino() == current_userns_meta.ino(),
        "refusing nftables apply: current network namespace is not owned by the mapped user namespace"
    );
    Ok(())
}

type CtxNew = unsafe extern "C" fn(u32) -> *mut libc::c_void;
type CtxFree = unsafe extern "C" fn(*mut libc::c_void);
type CtxBuffer = unsafe extern "C" fn(*mut libc::c_void) -> libc::c_int;
type RunFromBuffer = unsafe extern "C" fn(*mut libc::c_void, *const libc::c_char) -> libc::c_int;
type GetBuffer = unsafe extern "C" fn(*const libc::c_void) -> *const libc::c_char;

struct NftLibrary(*mut libc::c_void);

impl NftLibrary {
    fn load() -> Result<Self> {
        let soname = CString::new("libnftables.so.1").expect("static library name");
        let handle = unsafe { libc::dlopen(soname.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            bail!("load libnftables.so.1: {}", dynamic_loader_error());
        }
        Ok(Self(handle))
    }

    fn api(&self) -> Result<NftApi> {
        macro_rules! load_symbol {
            ($name:literal, $signature:ty) => {{
                let name = CString::new($name).expect("static symbol name");
                unsafe {
                    libc::dlerror();
                }
                let raw = unsafe { libc::dlsym(self.0, name.as_ptr()) };
                if raw.is_null() {
                    bail!("libnftables missing {}: {}", $name, dynamic_loader_error());
                }
                // POSIX specifies that dlsym's result can be converted to the
                // function pointer associated with the named symbol.
                unsafe { std::mem::transmute::<*mut libc::c_void, $signature>(raw) }
            }};
        }

        Ok(NftApi {
            ctx_new: load_symbol!("nft_ctx_new", CtxNew),
            ctx_free: load_symbol!("nft_ctx_free", CtxFree),
            buffer_output: load_symbol!("nft_ctx_buffer_output", CtxBuffer),
            buffer_error: load_symbol!("nft_ctx_buffer_error", CtxBuffer),
            run_from_buffer: load_symbol!("nft_run_cmd_from_buffer", RunFromBuffer),
            get_output: load_symbol!("nft_ctx_get_output_buffer", GetBuffer),
            get_error: load_symbol!("nft_ctx_get_error_buffer", GetBuffer),
        })
    }
}

impl Drop for NftLibrary {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}

fn dynamic_loader_error() -> String {
    let message = unsafe { libc::dlerror() };
    if message.is_null() {
        "unknown dynamic-loader error".to_owned()
    } else {
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    }
}

struct NftApi {
    ctx_new: CtxNew,
    ctx_free: CtxFree,
    buffer_output: CtxBuffer,
    buffer_error: CtxBuffer,
    run_from_buffer: RunFromBuffer,
    get_output: GetBuffer,
    get_error: GetBuffer,
}

struct NftContext {
    ptr: *mut libc::c_void,
    free: CtxFree,
}

impl NftContext {
    fn new(api: &NftApi) -> Result<Self> {
        let ptr = unsafe { (api.ctx_new)(0) };
        ensure!(!ptr.is_null(), "nft_ctx_new returned a null context");
        Ok(Self {
            ptr,
            free: api.ctx_free,
        })
    }

    fn buffer(&self, api: &NftApi) -> Result<()> {
        ensure!(
            unsafe { (api.buffer_output)(self.ptr) } == 0,
            "nft_ctx_buffer_output failed"
        );
        ensure!(
            unsafe { (api.buffer_error)(self.ptr) } == 0,
            "nft_ctx_buffer_error failed"
        );
        Ok(())
    }

    fn text(&self, get: GetBuffer) -> String {
        let buffer = unsafe { get(self.ptr) };
        if buffer.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(buffer) }
                .to_string_lossy()
                .into_owned()
        }
    }
}

impl Drop for NftContext {
    fn drop(&mut self) {
        unsafe {
            (self.free)(self.ptr);
        }
    }
}

/// Apply a libnftables command buffer in the calling thread's current network
/// namespace. No command interpreter or external process is used.
pub fn apply(script: &str) -> Result<String> {
    require_isolated_thread_namespace()?;
    let script = CString::new(script).context("nftables script contains NUL")?;

    let library = NftLibrary::load()?;
    let api = library.api()?;
    let context = NftContext::new(&api)?;
    context.buffer(&api)?;

    let status = unsafe { (api.run_from_buffer)(context.ptr, script.as_ptr()) };
    let output = context.text(api.get_output);
    let error = context.text(api.get_error);
    if status != 0 {
        let mut message = format!("libnftables apply failed with status {status}");
        if !error.trim().is_empty() {
            message.push_str("\nlibnftables error:\n");
            message.push_str(error.trim_end());
        }
        if !output.trim().is_empty() {
            message.push_str("\nlibnftables output:\n");
            message.push_str(output.trim_end());
        }
        bail!("{message}");
    }

    if error.trim().is_empty() {
        Ok(output)
    } else if output.trim().is_empty() {
        Ok(error)
    } else {
        Ok(format!("{}\n{}", output.trim_end(), error.trim_end()))
    }
}

#[cfg(test)]
mod tests {
    use super::rules;

    #[test]
    fn direct_eim_replaces_table_and_uses_epoch_zone() {
        let script = rules("a", "direct_eim", 7).unwrap();
        assert!(script.starts_with("destroy table ip reader_isp\nadd table ip reader_isp\n"));
        assert!(script.contains("ct zone set 7"));
        assert!(script.contains("snat to 203.0.113.2\n"));
        assert!(script.contains("counter name peer_attempts"));
        assert!(script.contains("counter name peer_forwarded"));
        assert!(script.contains("counter name peer_dropped"));
        assert!(!script.contains("42000-42999"));
    }

    #[test]
    fn strict_ranges_are_distinct_between_sides_and_destinations() {
        let a = rules("a", "strict_sym", 8).unwrap();
        let b = rules("b", "strict_sym", 8).unwrap();
        for range in ["40000-40999", "41000-41999", "42000-42999"] {
            assert!(a.contains(range));
        }
        for range in ["43000-43999", "44000-44999", "45000-45999"] {
            assert!(b.contains(range));
        }
    }

    #[test]
    fn public_hub_forward_exists_only_on_side_b() {
        let a = rules("a", "public_hub", 9).unwrap();
        let b = rules("b", "public_hub", 9).unwrap();
        assert!(!a.contains("dnat to"));
        assert!(b.contains("dnat to 10.76.0.2:51820"));
        assert!(!b.contains("meta l4proto udp dport"));
    }

    #[test]
    fn rejects_unknown_inputs_and_zone_zero() {
        assert!(rules("c", "direct_eim", 1).is_err());
        assert!(rules("a", "unknown", 1).is_err());
        assert!(rules("a", "direct_eim", 0).is_err());
    }
}
