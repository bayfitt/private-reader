#!/usr/bin/env python3
"""Inside the isolated namespace only. Exercise the pinned broker and real Arti."""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import subprocess as sp
import tempfile
import time

HERE = Path(__file__).resolve().parent
P = runpy.run_path(str(HERE / "puzzle-boot.py"))
require, run, sha = P["require"], P["run"], P["sha"]


def stop(proc):
    if proc is not None and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=4)
        except sp.TimeoutExpired:
            proc.kill()
            proc.wait()


def wait_for(predicate, seconds, procs, stage):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        for name, proc in procs:
            if proc.poll() is not None:
                raise RuntimeError(f"{name} exited {proc.returncode} during {stage}")
        time.sleep(0.2)
    raise TimeoutError(stage)


def check_guest(path):
    text = path.read_bytes()
    if re.search(rb"panicked at|Kernel panic|Oops:|startup or service failure", text):
        raise RuntimeError("guest startup failed, see private serial log")
    return all(marker in text for marker in [
        b"puzzle-init: handing off to broker",
        b"guest seccomp active before Tokio", b"Tor bootstrap complete",
        b"restricted service launched",
    ])


def boot(image, path, work, serial):
    with serial.open("wb") as log:
        return sp.Popen([image / "bin/firecracker", "--no-api", "--config-file", path],
                        cwd=work, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT)


def exercise(args, work):
    image = args.candidate / "image"
    released = args.candidate / "release-test"
    gate = json.loads((released / "root-checks.json").read_text())
    kernel, root = image / "vmlinux", released / "rootfs.pzfs"
    require(gate["boots"] == 7 and gate["ext2_check"] and gate["replacement_rejected"]
            and gate["snapshot_bytes_preserved"] and gate["manifest_tamper_rejected"],
            "incomplete disk gates")
    run("sha256sum", "-c", "SHA256SUMS", cwd=image)
    run("sha256sum", "-c", "SHA256SUMS", cwd=args.build)
    require(sha(kernel) == gate["kernel_sha256"] and sha(root) == gate["root_sha256"]
            and sha(args.build / "asterinas") == gate["broker_sha256"] == sha(image / "bin/headscale_mini")
            and (released / "manifest.sha256").read_text().strip() == gate["manifest_sha256"],
            "image changed since gate")
    probe = args.candidate / "probe"
    offline = json.loads((probe / "boots/offline-boot.json").read_text())
    require(offline["boots"] == 2 and offline["network_interfaces"] == 0 and offline["ext2_check"]
            and offline["kernel_sha256"] == gate["kernel_sha256"]
            and offline["rootfs_sha256"] == sha(probe / "rootfs.pzfs")
            and offline["manifest_sha256"] == (probe / "manifest.sha256").read_text().strip(),
            "offline probe tests missing or mismatched")
    broker = args.build / "arti-probe"
    args.out.mkdir(parents=True, exist_ok=True)
    serial = args.out / "serial.log"
    start = time.monotonic()
    events = {}
    def mark(label):
        events[label] = round(time.monotonic() - start, 3)
        print(label, events[label], flush=True)
    cli = vm = None
    try:
        cmd = [args.client, work, broker]
        if args.bootstrap_only:
            cmd.append("--provision-only")
        if args.restart:
            (work / "test-restart").touch()
        with (args.out / "client.log").open("wb") as log:
            cli = sp.Popen(cmd, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT)
        clients = [("client", cli)]
        if args.bootstrap_only:
            require(cli.wait(timeout=30) == 0, "provisioning failed")
            clients = []
        else:
            wait_for((work / "ready").exists, 30, clients, "provisioning")
        identity = (work / "state/reader/hostname").read_text().strip()
        require(re.fullmatch("[a-z2-7]{56}[.]onion", identity), "bad disposable identity")
        state = P["make_state"](work, work / "reader.slots")
        mark("provisioned")
        config = P["config"](root, state, kernel, gate["manifest_sha256"])
        config["boot-source"]["boot_args"] = config["boot-source"]["boot_args"].replace(
            "hsm.smoke=1", "hsm.smoke=0 hsm.iface=eth0 hsm.ip=10.0.2.15 "
                           "hsm.netmask=255.255.255.0 hsm.gateway=10.0.2.2")
        config["network-interfaces"] = [{"iface_id": "eth0", "host_dev_name": "guest",
                                        "guest_mac": "06:00:ac:10:00:0f"}]
        # Boot only the compact release, never the instrumented provisioning CLI.
        path = work / "fc.json"
        path.write_text(json.dumps(config))
        vm = boot(image, path, work, serial)
        mark("started")
        wait_for(lambda: check_guest(serial), 320, [("guest", vm)] + clients, "Tor bootstrap")
        mark("bootstrapped")
        if not args.bootstrap_only:
            signal = work / "hostname.tmp"
            signal.write_text(identity)
            signal.replace(work / "hostname")
            wait_for((work / "opened").exists, 360, [("guest", vm)] + clients, "onion and WireGuard")
            require((work / "opened").read_text() == "primary-route-and-chapter-verified\n"
                    and not (work / "completed").exists(), "invalid primary test markers")
            require(vm.poll() is None and check_guest(serial), "guest stopped before chapter")
            mark("primary")
            wait_for((work / "denied").exists, 130, [("guest", vm)] + clients, "authorization check")
            require((work / "denied").read_text() == "missing-client-auth\n"
                    and not (work / "completed").exists(), "missing rejection marker")
            require(vm.poll() is None and check_guest(serial), "guest stopped before denial")
            mark("unauthorized_denied")
        stop(vm)
        mark("broker_stopped")
        if not args.bootstrap_only:
            (work / "stopped").touch()
            if args.restart:
                wait_for((work / "completed").exists, 30, clients, "cached reopen")
            else:
                require(cli.wait(timeout=30) == 0, "cached reopen failed")
            require((work / "completed").read_text() == "cached-route-and-chapter-verified\n",
                    "cached route not verified")
            mark("cached")
        if args.restart:
            (args.out / "e2fsck-first.log").write_text(run("/usr/sbin/e2fsck", "-fn", state) + "\n")
            wait_for((work / "fresh-hub").exists, 15, clients, "stateless hub restart")
            require(not (work / "mobile/lease.bin").exists(), "lease was not evicted")
            serial = args.out / "serial-restart.log"
            vm = boot(image, path, work, serial)
            mark("restarted")
            wait_for(lambda: check_guest(serial), 320, [("guest", vm)] + clients, "Tor restart")
            mark("rebootstrapped")
            (work / "renew").write_text("restarted\n")
            require(cli.wait(timeout=320) == 0 and vm.poll() is None and check_guest(serial),
                    "renewal without invite failed")
            require((work / "renewed").read_text() == "same-device-and-chapter-verified\n"
                    and (work / "mobile/lease.bin").is_file(), "missing renewal marker")
            mark("renewed")
            stop(vm)
        require(sha(root) == gate["root_sha256"], "read-only disk changed")
        (args.out / "e2fsck.log").write_text(run("/usr/sbin/e2fsck", "-fn", state) + "\n")
        (args.out / "result.json").write_text(json.dumps({
            "root": gate["root_sha256"], "kernel": gate["kernel_sha256"],
            "manifest": gate["manifest_sha256"], "broker": gate["broker_sha256"],
            "client": sha(args.client), "bootstrap_only": args.bootstrap_only,
            "native_reader": None if args.bootstrap_only else {
                "restricted_onion_registration": True,
                "unauthorized_client": "OnionServiceMissingClientAuth",
                "x_wing_psk": True,
                "wireguard_fixed_chapter": True,
                "brokerless_cached_reopen": True,
                "restarted_without_invite_or_lease": args.restart,
            },
            "elapsed_sec": events, "ext2_check": True,
        }, indent=2) + "\n")
    finally:
        stop(cli)
        stop(vm)


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("candidate", "build", "client", "out"):
        parser.add_argument(key, type=lambda s: Path(s).resolve(strict=True))
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--bootstrap-only", action="store_true")
    mode.add_argument("--restart", action="store_true")
    args = parser.parse_args()
    require(os.getuid() == 0 and Path("/proc/self/uid_map").read_text().split()[-1] == "1"
            and "10.0.2.2/24" in run("ip", "-4", "addr", "show", "guest")
            and "uplink" in run("ip", "-4", "route", "show", "default"),
            "requires the disposable network lab")
    # live-net.sh gives this PID namespace its own tmpfs. Even a SIGKILL
    # must not leave the one-use invite, onion keys or ext2 disk in the report.
    require(any(fields[4] == "/tmp" and fields[fields.index("-") + 1] == "tmpfs"
                for fields in (line.split() for line in Path("/proc/self/mountinfo").read_text().splitlines())),
            "requires the disposable tmpfs")
    with tempfile.TemporaryDirectory(prefix="ephemeral-", dir="/tmp") as temp:
        exercise(args, Path(temp))


if __name__ == "__main__":
    main()
