"""Signed Android APK <> restricted onion <> Asterinas <> real WireGuard hub.

Runs only under live-net.sh in a disposable namespace. The only Internet path
is TCP for Tor. All UDP addresses belong to the local two-firewall simulator.
"""
import json
import math
import os
from pathlib import Path
import re
import runpy
import shutil
import statistics
import subprocess as sp
import time

S = runpy.run_path(str(Path(__file__).with_name("android_scenario.py")))
C = runpy.run_path(str(Path(__file__).with_name("android_client.py")))
P, LIVE, wait, stop, require, sha, run, KIT = (
    S[k] for k in ("P", "LIVE", "wait", "stop", "require", "sha", "run", "KIT")
)


def android_wifi(adb):
    """Inside the private AVD only. Check which transport won the default."""
    adb("shell", "svc", "wifi", "enable")
    adb("shell", "svc", "data", "disable")

    def active():
        info = adb("shell", "dumpsys", "connectivity").decode(errors="replace")
        default = re.search(r"Active default network:\s*(\d+)", info)
        return bool(default and any(("network{" + default[1] + "}") in line
                                    and "Transports: WIFI" in line for line in info.splitlines()))
    wait(active, 35, [], "Android default network Wi-Fi")


def instrument(tests, mode, out):
    # A process restart invalidates the old data socket. Use the real JNI
    # request path directly so Android's passage cache cannot hide a failure.
    adb = tests.adb
    log = out / ("reader-" + mode + ".log")
    adb("shell", "am", "force-stop", C["PACKAGE"])
    with log.open("xb") as f:
        adb("shell", "am", "instrument", "-w", "-r", "-e", "mode", mode,
            C["TEST"], timeout=400 if mode in ("nat-wan", "nat-blocked", "nat-symmetric") else 350, log=f)
    trace = log.read_text(errors="replace")
    require("outcome=PASS " + mode in trace, "Reader failed during " + mode)
    require("stage=device " + tests.identities["first"] in trace, "changed identity")
    require("refreshing through Tor" in trace and "hub confirmed=true" in trace,
            "missing signed refresh")
    return trace


def timed_reads(trace, out):
    samples = [dict(index=int(i), bytes=int(size), elapsed_ms=int(ms), sha256=digest)
               for i, size, ms, digest in re.findall(
                   r"stage=timing (\d+) (\d+) (\d+) ([0-9a-f]{64})", trace)]
    order = list(range(4)) * 9 + list(range(4, 10))
    require([s["index"] for s in samples] == order, "incomplete timed reads")
    warm = [s["elapsed_ms"] for s in samples[4:36]]
    require(min(warm) >= 60, "emulated round-trip missing")
    report = dict(added_one_way_ms=30, samples=samples, verified=len(samples),
                  warm_p50_ms=statistics.median(warm),
                  warm_p95_ms=sorted(warm)[math.ceil(0.95 * len(warm)) - 1],
                  catalog_ms=sum(s["elapsed_ms"] for s in samples[36:]),
                  catalog_bytes=sum(s["bytes"] for s in samples[36:]))
    (out / "wireguard-timing.json").write_text(json.dumps(report, indent=2) + "\n")


def exercise(work, candidate, build, hub, out, snapshot, pin, mode, adb):
    routed = mode == "routed6"
    require(mode in ("wifi", "routed6") and KIT.joinpath("reader.slots").is_file()
            and "CapEff:\t0000000000000000" in Path("/proc/self/status").read_text(),
            "use the private Android Wi-Fi namespace")
    image, root, kernel, gates = S["check_build"](candidate, build)
    keys = work / "keys"
    shutil.copytree(KIT / "keys", keys)
    disk = P["make_state"](work, KIT / "reader.slots")
    identity = sha(KIT / "reader/hostname")
    serial, hublog = out / "serial.log", out / "hub.log"
    path = work / "guest.json"
    stats, rules = out / "nat.json", work / "rules.json"
    vm = data = simulator = None
    start = time.monotonic()
    progress = {}
    cases = []

    def mark(label):
        progress[label] = round(time.monotonic() - start, 3)
        print(label, progress[label], flush=True)
        (out / "progress.json").write_text(json.dumps(progress, indent=2))

    def launch(name, cmd, **kwargs):
        with name.open("xb") as f:
            return sp.Popen(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, **kwargs)

    try:
        android_wifi(adb)
        mark("android_default_wifi_cellular_off")
        tests = C["Client"](adb, out, mark)
        tests.prepare()
        rules.write_text(json.dumps({"expire_epoch": 0}))
        simulator = launch(out / "simulator.log", [
            "/usr/bin/python3", "-B", "/wifi-nat.py", "--mode", "normal",
            "--stats", stats, "--control", rules] + (["--routed6"] if routed else []))
        procs = [("simulator", simulator)]
        wait(stats.exists, 15, procs, "Wi-Fi simulator")
        bind6 = "2001:db8:421::1" if routed else "fd00:421::1"
        data = launch(hublog, [hub, "serve", keys, snapshot, pin, "10.0.2.2", bind6],
                      env=dict(os.environ, READER_STUN_SERVERS="192.0.2.5:3478,[2001:db8:421::5]:3478"))
        procs.append(("hub", data))
        wait(lambda: b"IPv6 UDP listener" in hublog.read_bytes(), 180, procs, "dual-stack corpus")
        mark("verified_corpus")
        S["guest_config"](root, disk, kernel, gates["manifest_sha256"], path)
        vm = LIVE["boot"](image, path, work, serial)
        procs.append(("broker", vm))
        wait(lambda: b"hub acknowledged generation " in serial.read_bytes(), 60, procs, "peer table")
        mark("signed_hub_ack")
        wait(lambda: LIVE["check_guest"](serial), 300, procs, "Arti bootstrap")
        mark("live_tor")
        wait(lambda: b"onion status " in serial.read_bytes() and b"reachable=true" in serial.read_bytes(),
             300, procs, "onion publication")
        mark("restricted_onion_published")
        scenarios = [
            ("first", "IPv6", {}),
            ("nat-ipv4", "IPv4", {"block_ipv6": True}),
            ("nat-loss", "IPv4", {"block_ipv6": True, "drop_first": True}),
            ("nat-symmetric", None, {"block_ipv6": True, "endpoint_dependent": True}),
            ("nat-address-only", "IPv4", {"block_ipv6": True, "endpoint_dependent": True,
                                          "hub_address_only": True}),
            ("nat-blocked", None, {"block_all": True}),
            ("nat-dual", "IPv6", {"endpoint_dependent": True}),
            ("nat-wan", "IPv4", {"block_ipv6": True, "wan_delay": True}),
            ("nat-restored", "IPv6", {}),
        ]
        if routed:
            scenarios = [("first", "IPv6", {"endpoint_dependent": True})]

        def sample():
            return json.loads(stats.read_text())

        for epoch, (name, family, overrides) in enumerate(scenarios):
            settings = dict(block_all=False, block_ipv6=False, drop_first=False,
                            endpoint_dependent=False, hub_address_only=False, wan_delay=False)
            settings.update(overrides)
            tmp = rules.with_suffix(".pending")
            tmp.write_text(json.dumps(dict(settings, expire_epoch=epoch)))
            tmp.replace(rules)
            wait(lambda: sample()["counters"]["expire_events"] == epoch and sample()["controls"] == settings,
                 5, procs, "new firewall rules")
            # Allow the hub to refresh STUN if IPv6 became available again.
            if family:
                wait(lambda: sample()["nat_state"]["hub_stun_seen_v" + family[-1]], 25, procs, "hub reflection")
                time.sleep(.35)
            before = sample()["counters"]
            mark("start_" + name)
            if not epoch:
                tests.instrument(adb, "first")
                trace = (out / "reader-first.log").read_text()
                require("hub confirmed=true" in trace and "stage=real catalog 6620" in trace
                        and "stage=exact responses 13" in trace, "initial two-sided registration")
            else:
                trace = instrument(tests, name, out)
            time.sleep(.65)
            now = sample()
            delta = {k: n - before[k] for k, n in now["counters"].items()}
            (out / (name + ".json")).write_text(json.dumps(dict(stats=now, delta=delta), indent=2))
            require(not delta["send_errors"] and not delta["phone_source_tuple_mismatches"],
                    "phone changed UDP source or simulator dropped sends")
            if routed:
                observed = now["endpoints"]["phone_observed_host_v6"]
                require(observed and observed["address"] == "2001:db8:421::7"
                        and observed == now["endpoints"]["phone_public_v6"]
                        and not now["ipv6_port_translated"] and delta["stun_replies.phone_v6"]
                        and delta["forwards.phone_to_hub"] == delta["forwards.hub_to_phone"] == 0
                        and "Direct WireGuard · IPv6 UDP" in trace,
                        "expected untranslated IPv6 with zero user-space forwarding")
            elif family:
                require(delta["phone_source_tuple_matches"] >= delta["forwards.phone_to_hub"]
                        == delta["phone_public_tuple_sent"] > 0, "wrong phone mapping")
                require(now["nat_state"]["phone_to_hub_v" + family[-1]]
                        and now["nat_state"]["hub_to_phone_v" + family[-1]], "one-sided")
                require(f"Direct WireGuard · {family} UDP" in trace, "unexpected family " + name)
                require(delta["forwards.phone_to_hub"] and delta["forwards.hub_to_phone"]
                        and delta["stun_replies.phone_v" + family[-1]],
                        "missing two-sided packet evidence")
                if epoch:
                    require("stage=exact responses 4" in trace, "fresh reads missing")
                if settings["endpoint_dependent"]:
                    require(delta["symmetric_filter_drops"] > 0, "strict IPv4 mapping untested")
                if settings["hub_address_only"]:
                    require(delta["changed_peer_port_sent"] == delta["forwards.phone_to_hub"]
                            and delta["changed_peer_port_returned"] == delta["forwards.hub_to_phone"],
                            "WireGuard did not return to the changed IPv4 mapping")
                if settings["drop_first"]:
                    require(delta["dropped_first_forward"] == 1, "loss not exercised")
                if settings["wan_delay"]:
                    require(delta["delayed_frames"] == delta["released_frames"] > 0,
                            "delayed packet accounting failed")
                    timed_reads(trace, out)
            else:
                require(delta["forwards.phone_to_hub"] == delta["forwards.hub_to_phone"] == 0
                        and "Tor WireGuard relay · same signed hub membership · Tor active" in trace
                        and "Encrypted Tor WireGuard relay handshake complete" in trace
                        and "stage=exact responses 4" in trace,
                        "expected live encrypted reads over Tor after direct UDP failed")
                if settings["endpoint_dependent"]:
                    require(delta["stun_replies.phone_v4"] and delta["phone_source_tuple_matches"],
                            "failure before NAT filtering")
                require(delta["symmetric_filter_drops" if settings["endpoint_dependent"] else "blocked.ipv4"],
                        "missing rejection evidence")
            require("peers=1" in hublog.read_text() and LIVE["check_guest"](serial), "broker or hub lost")
            responses = 13 if not epoch else 4
            cases.append(dict(name=name, transport=family or "Tor WireGuard", responses=responses + (42 if settings["wan_delay"] else 0),
                              udp_delta=delta))
            mark("verified_" + name)

        stop(vm)
        vm = None
        restored = S["S"]["verify_disk"](work, build / "asterinas", disk, identity, 1)
        require(run(build / "asterinas", "abort-invites", restored).startswith("Invalidated 0 "),
                "invite not consumed")
        mark("broker_stopped_and_state_verified")
        stop(data)
        data = None
        stop(simulator)
        simulator = None
        tests.offline()
        report = dict(mode=mode, guest_root_sha256=sha(root), kernel_sha256=sha(kernel),
                      broker_sha256=sha(build / "asterinas"), hub_sha256=sha(hub),
                      app_sha256=tests.hashes["first"], manifest_pin=pin, elapsed_seconds=progress,
                      live_tor=True, external_data_path_tested=False, cases=cases)
        (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    finally:
        stop(vm)
        stop(data)
        stop(simulator)
