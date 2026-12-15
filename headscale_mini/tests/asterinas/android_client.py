"""Drive two fresh, isolated AVDs. Never invoke this on a developer device."""
from concurrent.futures import ThreadPoolExecutor
from functools import partial
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import time

LAB = runpy.run_path(str(Path(__file__).with_name("android_lab.py")))
require, sha = LAB["require"], LAB["sha"]
KIT = Path("/kit")
PACKAGE = "com.bayfitt.reader.gpu"
TEST = "com.bayfitt.reader.verify/com.bayfitt.reader.gpu.ReaderLab"


class Client:
    def __init__(self, adb, out, mark):
        self.adb, self.out, self.mark = adb, out, mark
        self.identities = {}
        self.hashes = {}
        self.reads = None
        self.print_spooler_available = None
        self.print_preview_count = None

    def install(self, adb, folder):
        apk, = (KIT / folder).glob("*.apk")
        require(b"Success" in adb("install", "-t", str(apk)), "Reader installation")
        # Check the actual base APK on the AVD, not just the file we sent.
        installed = adb("shell", "pm", "path", PACKAGE).decode().strip().removeprefix("package:")
        require(installed.startswith("/data/app/") and installed.endswith("/base.apk")
                and "\n" not in installed and " " not in installed, "installed APK path")
        actual = adb("shell", "sha256sum", installed).split()[0].decode()
        require(actual == sha(apk), "package manager APK hash mismatch")
        require(b"Success" in adb("install", "-r", "-t", str(KIT / "check.apk")), "test installation")
        return actual

    def instrument(self, adb, mode):
        log = self.out / f"reader-{mode}.log"
        adb("shell", "am", "force-stop", PACKAGE)
        adb("logcat", "-c")
        with log.open("xb") as f, ThreadPoolExecutor(max_workers=1) as pool:
            job = pool.submit(adb, "shell", "am", "instrument", "-w", "-r",
                              "-e", "mode", mode, TEST, timeout=350, log=f)
            if mode in ("first", "print-server"):
                while not job.done():
                    contents = log.read_bytes()
                    stage = (b"stage=visible Iggeres HaShmad 1" if mode == "first"
                             else b"stage=system print preview after layout")
                    if stage in contents:
                        image = adb("exec-out", "screencap", "-p", timeout=8, check=False)
                        if image.startswith(b"\x89PNG"):
                            name = "passage.png" if mode == "first" else "print-spooler-preview.png"
                            (self.out / name).write_bytes(image)
                            if mode == "print-server":
                                worker_log = self.out / "print-worker.log"
                                rows = re.findall(r"print result=([12]) bytes=(\d+) elapsed_ms=(\d+)",
                                                  worker_log.read_text() if worker_log.exists() else "")
                                self.print_preview_count = len(rows)
                        break
                    time.sleep(.15)
            job.result()
        trace = log.read_text(errors="replace")
        if "outcome=PASS " + mode not in trace:
            crash = adb("logcat", "-d", "-s", "AndroidRuntime:E", "libc:F", "DEBUG:F",
                        check=False, timeout=15)
            (self.out / f"crash-{mode}.log").write_bytes(crash)
            raise RuntimeError("Reader verification failed during " + mode)
        if mode == "profile":
            self.mark("signed_profile_jni")
            return
        digest = re.search(r"stage=device ([a-f0-9]{64})", trace)
        require(digest is not None, "missing identity check")
        self.identities[mode] = digest[1]
        if mode in ("print-server", "print-fallback"):
            require(self.identities[mode] == self.identities["first"], "Reader identity changed during print check")
            marker = "server metadata and PDF" if mode == "print-server" else "local print fallback"
            require(marker in trace, "print request did not report the expected renderer")
            if mode == "print-server" and self.print_spooler_available:
                require(self.print_preview_count is not None, "system print preview screenshot was not captured")
                require((self.out / "print-spooler-preview.png").is_file(), "system print preview image is missing")
                require("system print onLayout and onWrite completed" in trace,
                        "Android system print did not complete layout and write")
            if mode == "print-server" and not self.print_spooler_available:
                require("system print spooler unavailable" in trace,
                        "missing system print spooler was not reported separately")
            self.mark("android_" + mode)
            return
        if mode in ("wrong", "replay"):
            require(("unauthorized descriptor rejected" if mode == "wrong" else
                     "authenticated broker refusal, no lease or catalog") in trace,
                    "ambiguous negative result")
        else:
            require(self.identities[mode] == self.identities["first"], "Reader identity changed")
            rows = re.findall(r"stage=([^\n]+?) verified \d+ verses ([a-f0-9]{64})", trace)
            require([name for name, _ in rows] == [
                "Genesis 1", "Berakhot 2a",
                "Iggeres HaShmad 1", "Iggeres HaShmad 11",
                "Sefer Milchamot Hashem 1", "Sefer Milchamot Hashem 10"
            ], "expected both standard passages and the first and last sections of both private books")
            if self.reads is None:
                self.reads = rows
            require(self.reads == rows, "passage changed")
        self.mark("android_" + mode)

    def print_gate(self):
        require(os.environ.get("READER_PRINT_GATE") == "1", "isolated print worker is not enabled")
        worker_log = self.out / "print-worker.log"
        require(worker_log.is_file() and "print worker ready on private socket" in worker_log.read_text(),
                "sandboxed print worker did not start")
        spooler = self.adb("shell", "pm", "path", "com.android.printspooler", check=False, timeout=10)
        self.print_spooler_available = b"package:" in spooler
        self.print_preview_count = None
        before_rows = re.findall(r"print result=([12]) bytes=(\d+) elapsed_ms=(\d+)", worker_log.read_text())
        before = len(before_rows)
        self.instrument(self.adb, "print-server")
        server_trace = worker_log.read_text()
        after_server = re.findall(r"print result=([12]) bytes=(\d+) elapsed_ms=(\d+)", server_trace)
        require(len(after_server) >= before + 2
                and {row[0] for row in after_server[before:]} >= {"1", "2"},
                "Android print request did not fetch server metadata and PDF")
        if self.print_spooler_available:
            middle = self.print_preview_count
            require(middle is not None and middle <= len(after_server), "print worker preview checkpoint is invalid")
            layout_rows = after_server[before:middle]
            write_rows = after_server[before:]
            require(any(row[0] == "1" for row in layout_rows[2:]),
                    "PrintDocumentAdapter.onLayout did not fetch server metadata after its media-size change")
            # Android may already have written every page into the spool while
            # showing the preview. Save can reuse those exact pages.
            last_layout = max(n for n, row in enumerate(layout_rows) if row[0] == "1")
            require(any(row[0] == "2" for row in write_rows[last_layout + 1:]),
                    "no server PDF was written after the last layout")
            saved = self.adb("exec-out", "cat", "/sdcard/Download/readerlab-print-gate.pdf", timeout=12)
            require(saved.startswith(b"%PDF-") and saved.rstrip().endswith(b"%%EOF")
                    and 1000 < len(saved) <= 12_000_000, "invalid Save as PDF output")
            (self.out / "print-saved.pdf").write_bytes(saved)
            self.mark("android_print_spooler_preview_capture")
            self.mark("android_print_onlayout_metadata")
            self.mark("android_print_onwrite_pdf")
        else:
            self.mark("android_print_spooler_unavailable")
        socket = Path("/ipc/print.sock")
        require(socket.is_socket(), "private worker socket is missing")
        socket.unlink()
        self.instrument(self.adb, "print-fallback")
        after_fallback = worker_log.read_text()
        require(len(re.findall(r"print result=", after_fallback)) == len(re.findall(r"print result=", server_trace)),
                "fallback unexpectedly reached the stopped print socket")
        self.mark("server_print_and_local_fallback")

    def prepare(self):
        self.hashes["first"] = self.install(self.adb, "x86_64")
        self.instrument(self.adb, "profile")
        require(b"Success" in self.adb("shell", "pm", "clear", PACKAGE), "clean initial install")

    def first(self, run_print_gate=False, power_primary=None):
        self.instrument(self.adb, "first")
        if run_print_gate:
            self.print_gate()
        # Preserve the enrolled device on disk while the independent replay
        # AVD runs. Restart the original only after the broker is down.
        if power_primary:
            power_primary(False)
            self.mark("original_avd_powered_off")
        other = self.out / "second"
        other.mkdir(mode=0o700)
        adb = partial(self.adb, serial="emulator-5584")
        vm = LAB["emulator"](other, port=5584)
        try:
            LAB["android_ready"](vm, other, adb)
            self.hashes["replay"] = self.install(adb, "x86_64")
            require(self.hashes["first"] == self.hashes["replay"], "APK changed on replay")
            self.instrument(adb, "replay")
            require(self.identities["replay"] != self.identities["first"], "expected fresh device")
            self.mark("byte_identical_replay_refused")
            require(b"Success" in adb("uninstall", PACKAGE), "remove rejected installation")
            self.hashes["wrong"] = self.install(adb, "wrong")
            self.instrument(adb, "wrong")
            require(len(set(self.identities.values())) == 3, "device data survived uninstall")
            (self.out / "installed-sha256.json").write_text(json.dumps(self.hashes, indent=2))
        finally:
            adb("emu", "kill", timeout=10, check=False)
            LAB["stop"](vm)
            shutil.rmtree(other / "android", ignore_errors=True)

    def cached(self):
        apk = self.adb("shell", "pm", "path", PACKAGE).decode().strip().removeprefix("package:")
        require(apk.startswith("/data/app/") and apk.endswith("/base.apk")
                and not any(c.isspace() for c in apk), "original APK missing")
        require(self.adb("shell", "sha256sum", apk).split()[0].decode() == self.hashes["first"],
                "original APK changed after reboot")
        self.instrument(self.adb, "cached")

    def rotate(self, uri):
        location = "/data/local/tmp/reader-next.uri"
        try:
            self.adb("push", str(uri), location)
            self.adb("shell", "chmod", "600", location)
            self.instrument(self.adb, "rotate")
        finally:
            self.adb("shell", "rm", "-f", location, check=False)

    def offline(self):
        # Wait for Android's asynchronous route change in this private AVD.
        # Stopping the servers alone still leaves the phone online.
        self.adb("shell", "svc", "data", "disable")
        self.adb("shell", "svc", "wifi", "disable")
        LAB["wait"](lambda: not re.search(rb"Active default network:\s*\d+",
            self.adb("shell", "dumpsys", "connectivity")), 20, [], "Android offline")
        self.instrument(self.adb, "offline")
