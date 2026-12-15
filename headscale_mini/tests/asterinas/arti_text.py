"""A bounded Android-to-Arti transport benchmark isolated from the broker.

One test-only, restricted v3 service and a new Android emulator. No listener
on a host interface. No relay path added to the shipping Reader.
"""
import json
import math
from pathlib import Path
import runpy
import shutil
import statistics
import subprocess as sp
import time

wifi = runpy.run_path(str(Path(__file__).with_name("wifi_scenario.py")))
stop, wait, require, sha, KIT = (wifi[k] for k in ("stop", "wait", "require", "sha", "KIT"))
ORDER = list(range(4)) * 9 + list(range(4, 10))
MOBILE = "/data/local/tmp/reader-transport"


def compare(data, files, samples):
    require(len(samples) == len(ORDER), "incomplete performance measurements")
    offset = 0
    for i, sample in zip(ORDER, samples, strict=True):
        body = files[i]
        header = bytes([i]) + len(body).to_bytes(4, "big")
        require(data[offset:offset+5] == header and sample["index"] == i
                and sample["bytes"] == len(body), "incorrect framing or byte count")
        offset += 5
        require(data[offset:offset+len(body)] == body, "response content mismatch")
        offset += len(body)
    require(offset == len(data), "unexpected trailing payload")


def exercise(work, candidate, build, hub, out, snapshot, pin, mode, adb):
    require(mode == "arti-text" and pin == sha(snapshot / "manifest.bin"), "manifest mismatch")
    wifi["android_wifi"](adb)
    ref = json.loads((KIT / "reference.json").read_text())
    require(pin == ref["manifest_sha256"] and len(ref["payloads"]) == 10, "fixture provenance")
    files = []
    for i, entry in enumerate(ref["payloads"]):
        path = KIT / f"{i}.bin"
        require(i == entry["index"] and sha(path) == entry["sha256"], "incorrect test input")
        files.append(path.read_bytes())
        shutil.copyfile(path, work / path.name)
    require(sum(len(files[i]) for i in ORDER) < 5_000_000, "transfer budget exceeded")
    adb("shell", "mkdir", "-m", "700", MOBILE)
    adb("push", str(KIT / "android"), MOBILE + "/client")
    adb("shell", "chmod", "700", MOBILE + "/client")
    cred = work / "credential.json"
    start = time.monotonic()
    with (out / "service.log").open("xb") as log:
        service = sp.Popen([KIT / "service", work], stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT)
    try:
        wait(lambda: cred.is_file() and cred.stat().st_size > 0, 400, [("Arti", service)],
             "fresh restricted service publication")
        ready = round((time.monotonic() - start) * 1000)
        print("Restricted test onion ready in", ready, "ms", flush=True)
        require(cred.stat().st_mode & 0o077 == 0, "insecure test credential mode")
        adb("push", str(cred), MOBILE + "/credential.json")
        adb("shell", "chmod", "600", MOBILE + "/credential.json")
        with (out / "client.log").open("xb") as log:
            adb("shell", MOBILE + "/client", MOBILE + "/credential.json", timeout=400, log=log)
        # Let Android confirm the final byte-count receipt before teardown.
        (work / "client-closed").touch(mode=0o600, exist_ok=False)
        adb("pull", MOBILE + "/.tor-text-android/received.bin", str(work / "responses"))
        logs = (out / "client.log").read_text().splitlines()
        rows = [json.loads(line) for line in logs if line.startswith("{")]
        samples = [s for s in rows if s.get("event") == "sample"]
        stages = {s["name"]: s["elapsed_ms"] for s in rows if s.get("event") == "stage"
                  and s.get("name") in ("client_bootstrapped", "client_connected", "first_read")}
        require(len(stages) == 3 and stages["client_bootstrapped"] <= stages["client_connected"]
                <= stages["first_read"], "incomplete Android startup timings")
        require(rows[-1].get("event") == "complete" and rows[-1].get("samples") == len(ORDER)
                and rows[-1].get("bytes") == sum(len(files[i]) for i in ORDER), "incomplete run")
        require(service.wait(timeout=15) == 0, "service completion failed")
        server = json.loads((out / "service.log").read_text().splitlines()[-1])
        require(server["event"] == "complete" and server["requests"] == len(ORDER)
                and server["bytes"] == (work / "responses").stat().st_size,
                "server did not acknowledge the complete transcript")
        compare((work / "responses").read_bytes(), files, samples)
        elapsed = [row["elapsed_ms"] for row in samples]
        warm = elapsed[4:36]
        report = dict(reference=ref, service_ready_ms=ready, transport="Arti restricted onion test stream",
                      service_sha256=sha(KIT / "service"), client_sha256=sha(KIT / "android"),
                      all_responses_equal=True, verified=len(samples),
                      total_payload_bytes=sum(len(files[i]) for i in ORDER),
                      client_stages_ms=stages, first_request_ms=elapsed[0],
                      cold_first_read_ms=stages["first_read"], warm_count=len(warm),
                      client_retries=sum(s.get("name") == "retry" for s in rows),
                      warm_p50_ms=statistics.median(warm),
                      warm_p95_ms=sorted(warm)[math.ceil(.95 * len(warm)) - 1],
                      catalog_bytes=sum(map(len, files[4:])), catalog_ms=sum(elapsed[36:]),
                      samples=samples)
        (out / "result.json").write_text(json.dumps(report, indent=2) + "\n")
        print("Android Arti verified", report["verified"], "warm p50/p95", report["warm_p50_ms"],
              report["warm_p95_ms"], "catalog ms", report["catalog_ms"], flush=True)
    finally:
        stop(service)
        adb("shell", "rm", "-rf", MOBILE, check=False)
