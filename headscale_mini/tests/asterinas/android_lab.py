#!/usr/bin/env python3
"""Firecracker and a fresh Android emulator in the live-net.sh lab only."""
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess as sp
import sys
import tempfile
import time

S = runpy.run_path(str(Path(__file__).with_name("servers.py")))
run, require, sha = S["run"], S["require"], S["sha"]
LIVE, P, wait, stop = S["LIVE"], S["P"], S["wait"], S["stop"]
SDK = Path("/sdk")
KIT = Path("/kit")
ADB = str(SDK/"platform-tools/adb")
SERIAL = "emulator-5582"


def adb(*args, timeout=75, check=True, serial=SERIAL, log=None):
    with sp.Popen([ADB, "-s", serial, *args], stdin=sp.DEVNULL,
                  stdout=log if log else sp.PIPE, stderr=sp.PIPE) as proc:
        try:
            output, _ = proc.communicate(timeout=timeout)
        except sp.TimeoutExpired:
            proc.kill()
            proc.wait()
            raise RuntimeError("ADB timeout during " + args[0]) from None
    if check:
        require(proc.returncode == 0, "ADB command failed: " + str(args[0]))
    return output


def emulator(out, port=5582, *, resume=False):
    # No inherited AVD, ADB keys, shared clipboard, host photos or accounts.
    home = out/"android"
    avds = home/"avd"
    device = avds/"ReaderQA.avd"
    if resume:
        require(port == 5582 and (device/"userdata-qemu.img").exists(),
                "original AVD data unavailable")
    device.mkdir(parents=True, mode=0o700, exist_ok=resume)
    env = os.environ.copy()
    env.update(HOME=str(home), ANDROID_HOME=str(SDK), ANDROID_SDK_ROOT=str(SDK),
                      ANDROID_USER_HOME=str(home/".android"), ANDROID_AVD_HOME=str(avds),
                      ANDROID_EMULATOR_HOME=str(home/".android"), XDG_RUNTIME_DIR="/tmp",
                      ANDROID_EMULATOR_USE_SYSTEM_LIBS="0",
                      PATH=str(SDK/"platform-tools")+":"+os.environ["PATH"])
    (home/".android").mkdir(mode=0o700, exist_ok=resume)
    (avds/"ReaderQA.ini").write_text(f"avd.ini.encoding=UTF-8\npath={device}\ntarget=android-30\n")
    (device/"config.ini").write_text("""AvdId = ReaderQA
avd.ini.displayname = Reader QA
avd.ini.encoding = UTF-8
abi.type = x86_64
hw.cpu.arch = x86_64
hw.cpu.ncore = 2
hw.ramSize = 1536
hw.lcd.width = 720
hw.lcd.height = 1600
hw.lcd.density = 320
hw.keyboard = yes
hw.gpu.enabled = yes
hw.gpu.mode = software
image.sysdir.1 = system-images/android-30/google_apis/x86_64/
tag.display = Google APIs
tag.id = google_apis
PlayStore.enabled = false
disk.dataPartition.size = 4294967296
""")
    if port == 5582:
        os.environ.update(env)
        run(ADB, "start-server")
    else:
        # This AVD trusts the same isolated lab ADB server, but starts with
        # an entirely new userdata disk, app storage and keystore.
        public = Path(os.environ["ANDROID_USER_HOME"])/"adbkey.pub"
        if public.exists():
            shutil.copy2(public, home/".android/adbkey.pub")
    with (out/("reboot.log" if resume else "emulator.log")).open("xb") as log:
        return sp.Popen([SDK/"emulator/emulator", "-avd", "ReaderQA", "-port", str(port), "-no-window",
                         "-no-audio", "-no-snapshot", "-no-boot-anim", "-gpu", "software",
                         "-feature", "-Vulkan", "-accel", "on", "-no-metrics",
                         "-camera-back", "none", "-camera-front", "none"],
                        stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, env=env)


def android_ready(emu, out, adb=adb, *, resume=False):
    wait(lambda: adb("shell","getprop","sys.boot_completed",timeout=12,check=False).strip()==b"1",
         240,[("emulator",emu)],"Android boot")
    adb("shell","input","keyevent","82")
    report = {"sdk":adb("shell","getprop","ro.build.version.sdk").strip().decode(),
              "abi":adb("shell","getprop","ro.product.cpu.abi").strip().decode(),
              "fresh_avd":not resume}
    require(report["abi"]=="x86_64", "incorrect AVD")
    (out/("reboot.json" if resume else "emulator.json")).write_text(json.dumps(report))
    print("Private AVD ready", report, flush=True)


def main(candidate, build, hub, out, snapshot, pin, mode):
    emu = None
    def power_primary(on):
        nonlocal emu
        if on:
            emu = emulator(out, resume=True)
            android_ready(emu, out, resume=True)
        else:
            adb("emu", "kill", timeout=10)
            emu.wait(timeout=40)
    try:
        if mode!="native":
            emu=emulator(out)
            android_ready(emu,out)
        if mode!="boot":
            with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
                scenario = {"wifi": "wifi_scenario.py", "routed6": "wifi_scenario.py",
                            "arti-text": "arti_text.py"}.get(mode, "android_scenario.py")
                from_lab = runpy.run_path(str(Path(__file__).with_name(scenario)))
                opts = {"power_primary": power_primary} if mode == "full" else {}
                from_lab["exercise"](Path(tmp),candidate,build,hub,out,snapshot,pin,mode,adb,**opts)
    finally:
        if emu is not None:
            adb("emu","kill",timeout=10,check=False)
            stop(emu)
            sp.run([ADB,"kill-server"],timeout=10,check=False,stdout=sp.DEVNULL,stderr=sp.DEVNULL)
            # This is the newly-created AVD and all disposable client secrets.
            shutil.rmtree(out/"android", ignore_errors=True)


if __name__=="__main__":
    os.umask(0o077)
    require(os.getuid()==0 and Path("/proc/self/uid_map").read_text().split()[-1]=="1"
            and "10.0.2.2/24" in run("ip","-4","addr","show","guest")
            and "uplink" in run("ip","-4","route","show","default")
            and "CapEff:\t0000000000000000" in Path("/proc/self/status").read_text(),
            "use live-net.sh's private unprivileged namespace")
    main(*(Path(x) for x in sys.argv[1:6]),*sys.argv[6:])
