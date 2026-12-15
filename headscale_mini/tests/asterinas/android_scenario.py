"""Exercise the actual Reader client against the real Asterinas control plane.

Called by android_lab.py inside an isolated network, user and PID namespace.
The broker state is always copied to disposable ext2. Reader tests see only the
per-install assets. A control-plane shutdown never stops the separate data hub.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess as sp
import time

S=runpy.run_path(str(Path(__file__).with_name("servers.py")))
run, require, sha, wait, stop = [S[k] for k in ("run","require","sha","wait","stop")]
P,LIVE = S['P'],S['LIVE']
KIT=Path("/kit")


def check_build(candidate,build):
    image = candidate/"image"
    release = candidate/"release-test"
    root, kernel = release/"rootfs.pzfs", image/"vmlinux"
    gates = json.loads((release/"root-checks.json").read_text())
    offline = json.loads((candidate/"probe/boots/offline-boot.json").read_text())
    run("sha256sum","-c","SHA256SUMS",cwd=image)
    run("sha256sum","-c","SHA256SUMS",cwd=build)
    require(gates["boots"] == 7 and offline["boots"] == 2 and offline["ext2_check"]
            and gates["ext2_check"] and gates["replacement_rejected"]
            and gates["manifest_tamper_rejected"] and gates["snapshot_bytes_preserved"]
            and sha(root) == gates["root_sha256"]
            and sha(kernel) == gates["kernel_sha256"] == offline["kernel_sha256"]
            and sha(build/"asterinas") == gates["broker_sha256"] == sha(image/"bin/headscale_mini")
            and (release/"manifest.sha256").read_text().strip() == gates["manifest_sha256"],
            "candidate mismatch or incomplete offline verification")
    return image, root, kernel, gates


def guest_config(root, disk, kernel, manifest, path):
    config=P["config"](root,disk,kernel,manifest)
    args=config["boot-source"]["boot_args"]
    require("hsm.smoke=1" in args, "smoke switch missing")
    config["boot-source"]["boot_args"]=args.replace("hsm.smoke=1","hsm.smoke=0 hsm.iface=eth0 hsm.ip=10.0.2.15 hsm.netmask=255.255.255.0 hsm.gateway=10.0.2.2")
    config["network-interfaces"]=[{"iface_id":"eth0","host_dev_name":"guest","guest_mac":"06:00:ac:10:00:0f"}]
    path.write_text(json.dumps(config))


def native(work, out, mode, invite):
    log=out/("native-"+mode+".log")
    with log.open("xb") as f:
        result=sp.run([KIT/"reader-proof",work/"native",invite,KIT/"golden.json",mode],
                       stdin=sp.DEVNULL,stdout=f,stderr=sp.STDOUT,timeout=165)
    trace=log.read_text()
    require(result.returncode==0,"native client failed during "+mode)
    require("Direct WireGuard · IPv6 UDP" in trace, "native v6 route missing")
    require(sum(line.startswith("verified ") for line in trace.splitlines())==(13 if mode=="first" else 4), "real response count")


def rotate(work,build,reader):
    # The verified recovery snapshot is a private disposable copy. Keep all
    # registry keys, sequence counters, assignments and hub signatures.
    second=work/"second"
    second.mkdir(mode=0o700)
    replica=second/"reader"
    shutil.copytree(reader,replica,ignore=shutil.ignore_patterns("arti","cache","hostname"))
    cfg=json.loads((replica/"config.json").read_text())
    cfg["discovery"]=[run(KIT/"mint","new-discovery",second/"temp.auth")]
    (replica/"config.json").write_text(json.dumps(cfg))
    run(build/"arti-probe","provision-onion",replica)
    require(sha(replica/"hostname")!=sha(reader/"hostname"),"rotation did not change onion")
    run(KIT/"mint","issue",build/"asterinas",replica,KIT/"root","2",second/"invite",
        "[2001:db8:421::1]:51820","10.0.2.2:51820")
    run(build/"asterinas","pack-raw",replica,second/"slots")
    disk=P["make_state"](second,second/"slots")
    return disk,sha(replica/"hostname"),second/"invite/invite.uri"


def exercise(work,candidate,build,hub,out,snapshot,pin,mode,adb,*,power_primary=None):
    require(Path("/kit/reader.slots").is_file() and "CapEff:\t0000000000000000" in Path("/proc/self/status").read_text(),
            "missing immutable kit or capabilities not dropped")
    image,root,kernel,gates=check_build(candidate,build)
    keys=work/"keys"
    shutil.copytree(KIT/"keys",keys)
    disk=P["make_state"](work,KIT/"reader.slots")
    identity=sha(KIT/"reader/hostname")
    hublog=out/"hub.log"
    vm=data=None
    progress={}
    start=time.monotonic()
    def mark(label):
        progress[label]=round(time.monotonic()-start,3)
        print(label,progress[label],flush=True)
        (out/"progress.json").write_text(json.dumps(progress,indent=2))
    def launch(index):
        nonlocal vm
        serial=out/f"serial-{index}.log"
        path=work/f"guest{index}.json"
        guest_config(root,disk,kernel,gates["manifest_sha256"],path)
        vm=LIVE["boot"](image,path,work,serial)
        procs=[("broker",vm),("hub",data)]
        wait(lambda:b"hub acknowledged generation " in serial.read_bytes(),60,procs,"peer table")
        mark(f"ack{index}")
        wait(lambda:LIVE["check_guest"](serial),300,procs,"Arti bootstrap")
        mark(f"tor{index}")
        wait(lambda:b"onion status " in serial.read_bytes() and b"reachable=true" in serial.read_bytes(),300,procs,"onion publication")
        mark(f"published{index}")
    try:
        if mode=="full":
            tests=runpy.run_path(str(Path(__file__).with_name("android_client.py")))["Client"](adb,out,mark)
            tests.prepare()
        with hublog.open("xb") as f:
            data=sp.Popen([hub,"serve",keys,snapshot,pin,"0.0.0.0","::"],stdin=sp.DEVNULL,stdout=f,stderr=sp.STDOUT)
        wait(lambda:b"IPv6 UDP listener" in hublog.read_bytes(),180,[("hub",data)],"dual-stack corpus")
        mark("verified_corpus")
        launch(1)
        if mode=="native":
            native(work,out,"first",KIT/"native/bootstrap.json")
            mark("real_13_ipv6")
        else:
            tests.first(mode=="full" and os.environ.get("READER_PRINT_GATE")=="1",power_primary)
        require("peers=1" in hublog.read_text(),"peer not activated")
        stop(vm)
        vm=None
        mark("broker_stopped")
        if mode=="native":
            native(work,out,"cached",KIT/"native/bootstrap.json")
            mark("new_process_cached_4_ipv6")
        else:
            if power_primary:
                power_primary(True)
                mark("original_avd_rebooted_with_broker_off")
            tests.cached()
        reader=S["verify_disk"](work,build/"asterinas",disk,identity,1)
        disk,identity,uri=rotate(work,build,reader)
        launch(2)
        if mode=="native":
            native(work,out,"rotate",uri)
            mark("rotated_new_onion")
        else:
            tests.rotate(uri)
        require(data.poll() is None,"hub exited")
        stop(vm)
        vm=None
        restored=S["verify_disk"](work,build/"asterinas",disk,identity,2)
        require(run(build/"asterinas","abort-invites",restored).startswith("Invalidated 3 "),
                "new-device and rotation tokens were not both consumed")
        mark("invites_consumed_and_disks_checked")
        stop(data)
        data=None
        if mode=="full":
            tests.offline()
        report={"mode":mode,"guest_root_sha256":sha(root),"kernel_sha256":sha(kernel),
            "broker_sha256":sha(build/"asterinas"),"hub_sha256":sha(hub),"manifest_pin":pin,
            "elapsed_seconds":progress,"booted_brokers":2,"external_data_path_tested":False}
        (out/"result.json").write_text(json.dumps(report,indent=2)+"\n")
    finally:
        stop(vm)
        stop(data)
