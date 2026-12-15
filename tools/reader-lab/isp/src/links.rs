//! Direct rtnetlink construction of the disposable two-ISP topology.
//!
//! The caller is the mapped Reader wifi namespace. The four arguments identify
//! threads that hold fresh network namespaces created in the same user
//! namespace. All mutations are confined to those namespaces and the current
//! wifi namespace.

use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::TryStreamExt;
use rtnetlink::{
    new_connection,
    packet_route::link::{InfoKind, LinkAttribute, LinkInfo},
    Handle, LinkUnspec, LinkVeth, RouteMessageBuilder,
};
use std::{
    collections::HashSet,
    fs::{self, File},
    future::Future,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::fs::MetadataExt,
    pin::Pin,
    sync::Arc,
    thread,
};
use tokio::runtime::Builder;

const OWNER_ALIAS: &str = "reader-lab-isp-links:v1";

type NetFuture<T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'static>>;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct NamespaceId(u64);

struct NetNamespace {
    label: &'static str,
    tid: Option<i32>,
    net: Arc<File>,
    net_id: NamespaceId,
    user_id: NamespaceId,
}

struct Topology {
    wifi: NetNamespace,
    isp_a: NetNamespace,
    isp_b: NetNamespace,
    inet_ix: NetNamespace,
    test_srv: NetNamespace,
}

fn namespace_id(file: &File, label: &str) -> Result<NamespaceId> {
    let metadata = file
        .metadata()
        .with_context(|| format!("stat {label} namespace descriptor"))?;
    Ok(NamespaceId(metadata.ino()))
}

fn current_namespace() -> Result<NetNamespace> {
    let net = Arc::new(
        File::open("/proc/thread-self/ns/net").context("open current thread network namespace")?,
    );
    let user = Arc::new(
        File::open("/proc/thread-self/ns/user").context("open current thread user namespace")?,
    );
    Ok(NetNamespace {
        label: "wifi",
        tid: None,
        net_id: namespace_id(&net, "wifi network")?,
        user_id: namespace_id(&user, "wifi user")?,
        net,
    })
}

fn holder_namespace(tid: i32, label: &'static str) -> Result<NetNamespace> {
    ensure!(tid > 1, "invalid {label} namespace holder TID {tid}");
    let net = Arc::new(
        File::open(format!("/proc/{tid}/ns/net"))
            .with_context(|| format!("open {label} network namespace for TID {tid}"))?,
    );
    let user = Arc::new(
        File::open(format!("/proc/{tid}/ns/user"))
            .with_context(|| format!("open {label} user namespace for TID {tid}"))?,
    );
    Ok(NetNamespace {
        label,
        tid: Some(tid),
        net_id: namespace_id(&net, label)?,
        user_id: namespace_id(&user, label)?,
        net,
    })
}

fn mapped_uid_zero_only() -> Result<()> {
    let map = fs::read_to_string("/proc/thread-self/uid_map").context("read mapped uid table")?;
    let mut lines = map.lines().filter(|line| !line.trim().is_empty());
    let fields = lines
        .next()
        .context("empty uid map")?
        .split_whitespace()
        .collect::<Vec<_>>();
    ensure!(
        fields.len() == 3
            && fields[0] == "0"
            && fields[1].parse::<u64>().is_ok_and(|uid| uid != 0)
            && fields[2] == "1"
            && lines.next().is_none(),
        "refusing a user namespace without the single 0-to-nonzero uid mapping"
    );
    Ok(())
}

fn host_netns_inode() -> Option<NamespaceId> {
    let target = fs::read_link("/proc/1/ns/net").ok()?;
    let text = target.to_str()?;
    let inode = text
        .strip_prefix("net:[")?
        .strip_suffix(']')?
        .parse()
        .ok()?;
    Some(NamespaceId(inode))
}

fn netns_owner_userns(net: &File, label: &str) -> Result<NamespaceId> {
    // NS_GET_USERNS returns an fd for the user namespace that owns this netns.
    // This both enforces the requested common user namespace and rejects an
    // inherited host netns even when /proc/1 is hidden by the proc mount.
    let owner_fd = unsafe { libc::ioctl(net.as_raw_fd(), libc::NS_GET_USERNS as libc::c_ulong) };
    if owner_fd < 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("identify the user namespace owning {label}"));
    }
    let owner = unsafe { File::from_raw_fd(owner_fd) };
    namespace_id(&owner, label)
}

fn validate_topology(isp_a: i32, isp_b: i32, inet_ix: i32, test_srv: i32) -> Result<Topology> {
    mapped_uid_zero_only()?;
    let wifi = current_namespace()?;
    let isp_a = holder_namespace(isp_a, "isp_a")?;
    let isp_b = holder_namespace(isp_b, "isp_b")?;
    let inet_ix = holder_namespace(inet_ix, "inet_ix")?;
    let test_srv = holder_namespace(test_srv, "test_srv")?;

    let all = [&wifi, &isp_a, &isp_b, &inet_ix, &test_srv];
    let host_net = host_netns_inode();
    let mut seen_net = HashSet::new();
    let mut seen_tid = HashSet::new();
    for ns in all {
        ensure!(
            ns.user_id == wifi.user_id,
            "{} is outside the wifi user namespace",
            ns.label
        );
        ensure!(
            netns_owner_userns(&ns.net, ns.label)? == wifi.user_id,
            "{} is not owned by the mapped wifi user namespace",
            ns.label
        );
        ensure!(
            host_net != Some(ns.net_id),
            "refusing to configure the host network namespace ({})",
            ns.label
        );
        ensure!(
            seen_net.insert(ns.net_id),
            "duplicate network namespace supplied for {}",
            ns.label
        );
        if let Some(tid) = ns.tid {
            ensure!(seen_tid.insert(tid), "duplicate namespace holder TID {tid}");
        }
    }

    Ok(Topology {
        wifi,
        isp_a,
        isp_b,
        inet_ix,
        test_srv,
    })
}

fn in_namespace<T, F>(ns: &NetNamespace, f: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(Handle) -> NetFuture<T> + Send + 'static,
{
    let label = ns.label;
    let fd = ns.net.clone();
    thread::Builder::new()
        .name(format!("reader-isp-{label}"))
        .spawn(move || {
            if unsafe { libc::setns(fd.as_raw_fd(), libc::CLONE_NEWNET) } < 0 {
                return Err(std::io::Error::last_os_error())
                    .with_context(|| format!("enter {label} network namespace"));
            }

            let runtime = Builder::new_current_thread()
                .enable_all()
                .build()
                .context("build rtnetlink runtime")?;
            runtime.block_on(async move {
                let (connection, handle, _) =
                    new_connection().context("open rtnetlink connection")?;
                tokio::spawn(connection);
                f(handle).await
            })
        })
        .context("spawn namespace worker")?
        .join()
        .map_err(|_| anyhow!("{} namespace worker panicked", ns.label))?
}

async fn link_index(handle: &Handle, name: &str) -> Result<u32> {
    let mut links = handle.link().get().match_name(name).execute();
    let link = links
        .try_next()
        .await
        .with_context(|| format!("look up interface {name}"))?
        .ok_or_else(|| anyhow!("interface {name} is missing"))?;
    Ok(link.header.index)
}

// A targeted RTM_GETLINK returns ENODEV for a missing name. Inspect the
// small link dump for preflight/teardown, preserving actual Netlink errors.
async fn optional_link(
    handle: &Handle,
    name: &str,
) -> Result<Option<rtnetlink::packet_route::link::LinkMessage>> {
    let mut dump = handle.link().get().execute();
    while let Some(link) = dump.try_next().await? {
        if link
            .attributes
            .iter()
            .any(|attr| matches!(attr,LinkAttribute::IfName(n) if n==name))
        {
            return Ok(Some(link));
        }
    }
    Ok(None)
}

async fn ensure_absent(handle: &Handle, names: &[&str]) -> Result<()> {
    for name in names {
        ensure!(
            optional_link(handle, name).await?.is_none(),
            "refusing to replace existing interface {name}"
        );
    }
    Ok(())
}

async fn move_veth_peer(
    handle: &Handle,
    source_name: &str,
    peer_temp: &str,
    destination: &File,
) -> Result<()> {
    ensure_absent(handle, &[source_name, peer_temp]).await?;
    handle
        .link()
        .add(
            LinkVeth::new(source_name, peer_temp)
                .append_extra_attribute(LinkAttribute::IfAlias(OWNER_ALIAS.to_owned()))
                .build(),
        )
        .execute()
        .await
        .with_context(|| format!("create veth {source_name}/{peer_temp}"))?;

    let peer_index = link_index(handle, peer_temp).await?;
    handle
        .link()
        .change(
            LinkUnspec::new_with_index(peer_index)
                .setns_by_fd(destination.as_raw_fd())
                .build(),
        )
        .execute()
        .await
        .with_context(|| format!("move veth peer {peer_temp}"))
}

async fn rename_link(handle: &Handle, old: &str, new: &str) -> Result<()> {
    let index = link_index(handle, old).await?;
    handle
        .link()
        .change(
            LinkUnspec::new_with_index(index)
                .name(new.to_owned())
                .build(),
        )
        .execute()
        .await
        .with_context(|| format!("rename interface {old} to {new}"))
}

fn connect(
    source: &NetNamespace,
    source_name: &'static str,
    peer_temp: &'static str,
    destination: &NetNamespace,
    destination_name: &'static str,
) -> Result<()> {
    let target_fd = destination.net.clone();
    in_namespace(source, move |handle| {
        Box::pin(async move { move_veth_peer(&handle, source_name, peer_temp, &target_fd).await })
    })?;

    let old = peer_temp.to_owned();
    let new = destination_name.to_owned();
    in_namespace(destination, move |handle| {
        Box::pin(async move { rename_link(&handle, &old, &new).await })
    })
}

fn preflight(topology: &Topology) -> Result<()> {
    in_namespace(&topology.wifi, |handle| {
        Box::pin(async move { ensure_absent(&handle, &["phone0", "rl_peer_a0"]).await })
    })?;
    in_namespace(&topology.isp_a, |handle| {
        Box::pin(async move { ensure_absent(&handle, &["lan0", "wan0", "rl_peer_a1"]).await })
    })?;
    in_namespace(&topology.isp_b, |handle| {
        Box::pin(async move {
            ensure_absent(&handle, &["wan0", "lan0", "rl_peer_b0", "rl_peer_b1"]).await
        })
    })?;
    in_namespace(&topology.inet_ix, |handle| {
        Box::pin(async move { ensure_absent(&handle, &["phone0", "home0"]).await })
    })?;
    in_namespace(&topology.test_srv, |handle| {
        Box::pin(async move { ensure_absent(&handle, &["br0"]).await })
    })
}

async fn set_up(handle: &Handle, name: &str) -> Result<u32> {
    let index = link_index(handle, name).await?;
    handle
        .link()
        .change(LinkUnspec::new_with_index(index).up().build())
        .execute()
        .await
        .with_context(|| format!("bring up interface {name}"))?;
    Ok(index)
}

async fn add_address(handle: &Handle, index: u32, address: IpAddr, prefix: u8) -> Result<()> {
    handle
        .address()
        .add(index, address, prefix)
        .execute()
        .await
        .with_context(|| format!("add address {address}/{prefix}"))
}

async fn add_default_route(handle: &Handle, device: &str, gateway: Ipv4Addr) -> Result<()> {
    let index = link_index(handle, device).await?;
    let route = RouteMessageBuilder::<Ipv4Addr>::new()
        .gateway(gateway)
        .output_interface(index)
        .build();
    handle
        .route()
        .add(route)
        .execute()
        .await
        .with_context(|| format!("add default route via {gateway}"))
}

async fn add_host_route(
    handle: &Handle,
    device: &str,
    destination: Ipv4Addr,
    gateway: Ipv4Addr,
) -> Result<()> {
    let index = link_index(handle, device).await?;
    let route = RouteMessageBuilder::<Ipv4Addr>::new()
        .destination_prefix(destination, 32)
        .gateway(gateway)
        .output_interface(index)
        .build();
    handle
        .route()
        .add(route)
        .execute()
        .await
        .with_context(|| format!("add route to {destination} via {gateway}"))
}

fn enable_ipv4_forwarding() -> Result<()> {
    fs::write("/proc/sys/net/ipv4/ip_forward", "1")
        .context("enable IPv4 forwarding in this router namespace")
}

fn configure_wifi(ns: &NetNamespace) -> Result<()> {
    in_namespace(ns, |handle| {
        Box::pin(async move {
            let phone = set_up(&handle, "phone0").await?;
            add_address(&handle, phone, IpAddr::V4(Ipv4Addr::new(10, 77, 0, 2)), 30).await?;
            for destination in [
                Ipv4Addr::new(198, 51, 100, 1),
                Ipv4Addr::new(162, 159, 207, 0),
                Ipv4Addr::new(192, 0, 2, 5),
            ] {
                add_host_route(&handle, "phone0", destination, Ipv4Addr::new(10, 77, 0, 1)).await?;
            }
            Ok(())
        })
    })
}

fn configure_isp_a(ns: &NetNamespace) -> Result<()> {
    in_namespace(ns, |handle| {
        Box::pin(async move {
            enable_ipv4_forwarding()?;
            set_up(&handle, "lo").await?;
            let lan = set_up(&handle, "lan0").await?;
            let wan = set_up(&handle, "wan0").await?;
            add_address(&handle, lan, IpAddr::V4(Ipv4Addr::new(10, 77, 0, 1)), 30).await?;
            add_address(&handle, wan, IpAddr::V4(Ipv4Addr::new(203, 0, 113, 2)), 30).await?;
            add_default_route(&handle, "wan0", Ipv4Addr::new(203, 0, 113, 1)).await
        })
    })
}

fn configure_isp_b(ns: &NetNamespace) -> Result<()> {
    in_namespace(ns, |handle| {
        Box::pin(async move {
            enable_ipv4_forwarding()?;
            set_up(&handle, "lo").await?;
            let wan = set_up(&handle, "wan0").await?;
            let lan = set_up(&handle, "lan0").await?;
            add_address(&handle, wan, IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 30).await?;
            add_address(&handle, lan, IpAddr::V4(Ipv4Addr::new(10, 76, 0, 1)), 30).await?;
            add_default_route(&handle, "wan0", Ipv4Addr::new(198, 51, 100, 2)).await
        })
    })
}

fn configure_exchange(ns: &NetNamespace) -> Result<()> {
    in_namespace(ns, |handle| {
        Box::pin(async move {
            enable_ipv4_forwarding()?;
            let lo = set_up(&handle, "lo").await?;
            let phone = set_up(&handle, "phone0").await?;
            let home = set_up(&handle, "home0").await?;
            add_address(
                &handle,
                phone,
                IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1)),
                30,
            )
            .await?;
            add_address(
                &handle,
                home,
                IpAddr::V4(Ipv4Addr::new(198, 51, 100, 2)),
                30,
            )
            .await?;
            add_address(&handle, lo, IpAddr::V4(Ipv4Addr::new(162, 159, 207, 0)), 32).await?;
            add_address(&handle, lo, IpAddr::V4(Ipv4Addr::new(192, 0, 2, 5)), 32).await
        })
    })
}

fn configure_test_server(ns: &NetNamespace) -> Result<()> {
    in_namespace(ns, |handle| {
        Box::pin(async move {
            let br = set_up(&handle, "br0").await?;
            add_address(&handle, br, IpAddr::V4(Ipv4Addr::new(10, 76, 0, 2)), 30).await?;
            add_address(
                &handle,
                br,
                IpAddr::V6("2001:db8:440::1".parse::<Ipv6Addr>()?),
                128,
            )
            .await?;
            for destination in [
                Ipv4Addr::new(203, 0, 113, 2),
                Ipv4Addr::new(162, 159, 207, 0),
                Ipv4Addr::new(192, 0, 2, 5),
            ] {
                add_host_route(&handle, "br0", destination, Ipv4Addr::new(10, 76, 0, 1)).await?;
            }
            Ok(())
        })
    })
}

/// Construct the isolated ISP-A, ISP-B, exchange, and test-server links.
///
/// The holder IDs are TIDs of the namespace-owning threads; their open namespace
/// descriptors are retained throughout setup so PID/TID reuse cannot redirect
/// a `setns` or link move.
pub fn build(isp_a: i32, isp_b: i32, inet_ix: i32, test_srv: i32) -> Result<()> {
    let topology = validate_topology(isp_a, isp_b, inet_ix, test_srv)?;
    preflight(&topology)?;

    connect(
        &topology.wifi,
        "phone0",
        "rl_peer_a0",
        &topology.isp_a,
        "lan0",
    )?;
    connect(
        &topology.isp_a,
        "wan0",
        "rl_peer_a1",
        &topology.inet_ix,
        "phone0",
    )?;
    connect(
        &topology.isp_b,
        "wan0",
        "rl_peer_b0",
        &topology.inet_ix,
        "home0",
    )?;
    connect(
        &topology.isp_b,
        "lan0",
        "rl_peer_b1",
        &topology.test_srv,
        "br0",
    )?;

    configure_wifi(&topology.wifi)?;
    configure_isp_a(&topology.isp_a)?;
    configure_isp_b(&topology.isp_b)?;
    configure_exchange(&topology.inet_ix)?;
    configure_test_server(&topology.test_srv)
}

fn is_owned_veth(link: &rtnetlink::packet_route::link::LinkMessage) -> bool {
    let owned = link.attributes.iter().any(
        |attribute| matches!(attribute, LinkAttribute::IfAlias(alias) if alias == OWNER_ALIAS),
    );
    let veth = link.attributes.iter().any(|attribute| {
        matches!(
            attribute,
            LinkAttribute::LinkInfo(infos)
                if infos.iter().any(|info| matches!(info, LinkInfo::Kind(InfoKind::Veth)))
        )
    });
    owned && veth
}

/// Remove only the `phone0` veth endpoint created by this module from the
/// current private wifi namespace. Deleting that endpoint also makes the
/// kernel remove its paired `isp_a` endpoint; unrelated links are untouched.
pub fn cleanup() -> Result<()> {
    mapped_uid_zero_only()?;
    let wifi = current_namespace()?;
    ensure!(
        netns_owner_userns(&wifi.net, "wifi")? == wifi.user_id,
        "refusing a wifi namespace not owned by its mapped user namespace"
    );
    if host_netns_inode() == Some(wifi.net_id) {
        bail!("refusing to clean the host network namespace");
    }

    in_namespace(&wifi, |handle| {
        Box::pin(async move {
            let Some(link) = optional_link(&handle, "phone0").await? else {
                return Ok(());
            };
            if !is_owned_veth(&link) {
                return Ok(());
            }
            handle
                .link()
                .del(link.header.index)
                .execute()
                .await
                .context("remove owned phone0 veth")
        })
    })
}
