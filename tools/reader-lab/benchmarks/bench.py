#!/usr/bin/env python3
"""Run a bounded, private-lab benchmark against one Reader Hermit guest.

The client probes are ordinary HTTP requests to the Reader's private
100.64.0.1:8080 service and therefore require an already enrolled lab WireGuard
peer on the host. This program never handles or writes the response contents.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import signal
import socket
import subprocess
import sys
import time
from datetime import datetime, timezone
from typing import Any
from urllib.error import URLError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen


SCHEMA = 1
LAB_MARKER = ".reader-hermit-benchmark-lab"
LAB_MARKER_CONTENT = "reader-hermit-benchmark-lab-v1\n"
MAX_GET_BYTES = 16 * 1024 * 1024
MAX_PDF_BYTES = 12_000_000
MAX_PDF_REQUEST_BYTES = 20 * 1024
PASSAGE_PATH = re.compile(r"^/api/passages/[0-9a-f]{32}\.json$")


class BenchError(RuntimeError):
    pass


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def canonical_file(value: Any, label: str, *, allow_store_symlink: bool = False) -> Path:
    if not isinstance(value, str) or not value:
        raise BenchError(f"plan field {label!r} must be a non-empty path")
    supplied = Path(value)
    try:
        resolved = supplied.resolve(strict=True)
    except OSError as error:
        raise BenchError(f"{label} does not exist: {supplied}") from error
    if not resolved.is_file():
        raise BenchError(f"{label} must be a regular file")
    if supplied.is_symlink() and not (allow_store_symlink and str(resolved).startswith("/nix/store/")):
        raise BenchError(f"{label} cannot be a symlink outside /nix/store")
    return resolved


def safe_directory(value: Any, label: str) -> Path:
    if not isinstance(value, str) or not value:
        raise BenchError(f"plan field {label!r} must be a directory path")
    supplied = Path(value)
    if supplied.is_symlink():
        raise BenchError(f"{label} cannot be a symlink")
    try:
        resolved = supplied.resolve(strict=True)
    except OSError as error:
        raise BenchError(f"{label} does not exist: {supplied}") from error
    if not resolved.is_dir():
        raise BenchError(f"{label} must be a directory")
    return resolved


def below(path: Path, root: Path) -> bool:
    try:
        path.relative_to(root)
        return path != root
    except ValueError:
        return False


def load_plan(path: Path) -> tuple[dict[str, Any], str, dict[str, Any]]:
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 64 * 1024:
        raise BenchError("plan must be a regular file no larger than 64 KiB")
    raw = path.read_bytes()
    try:
        plan = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError) as error:
        raise BenchError("plan must be valid UTF-8 JSON") from error
    if not isinstance(plan, dict) or plan.get("schema") != SCHEMA:
        raise BenchError("unsupported benchmark plan schema")
    if plan.get("backend") != "hermit" or plan.get("profile") != "hermit-lab":
        raise BenchError("only a disposable hermit-lab profile is accepted")

    root = safe_directory(plan.get("lab_root"), "lab_root")
    if root.stat().st_mode & 0o077:
        raise BenchError("lab_root must be private (mode 0700)")
    marker = root / LAB_MARKER
    if marker.is_symlink() or not marker.is_file() or marker.read_text(encoding="utf-8") != LAB_MARKER_CONTENT:
        raise BenchError(f"lab_root must contain the exact {LAB_MARKER} marker")
    state = safe_directory(plan.get("state_dir"), "state_dir")
    if not below(state, root) or state.stat().st_mode & 0o077:
        raise BenchError("state_dir must be a private mode-0700 child of lab_root")
    if not (state / "reader").is_dir() or not (state / "reader.slots").is_file():
        raise BenchError("state_dir must contain reader/ and reader.slots")

    guest = canonical_file(plan.get("guest_elf"), "guest_elf", allow_store_symlink=True)
    snapshot = safe_directory(plan.get("snapshot_dir"), "snapshot_dir")
    manifest = snapshot / "manifest.bin"
    if manifest.is_symlink() or not manifest.is_file():
        raise BenchError("snapshot_dir must contain regular manifest.bin")
    expected_manifest = plan.get("manifest_sha256")
    if not isinstance(expected_manifest, str) or not re.fullmatch(r"[0-9a-f]{64}", expected_manifest):
        raise BenchError("manifest_sha256 must be a lowercase SHA-256 hex string")
    actual_manifest = sha256_file(manifest)
    if actual_manifest != expected_manifest:
        raise BenchError("manifest_sha256 does not match snapshot_dir/manifest.bin")
    for shard in snapshot.glob("shard-*.rkyv"):
        if shard.is_symlink() or not shard.is_file() or shard.stat().st_mode & 0o222:
            raise BenchError("snapshot shards must be regular read-only files")
    if not list(snapshot.glob("shard-*.rkyv")):
        raise BenchError("snapshot_dir has no shard-*.rkyv files")

    base_url = plan.get("base_url")
    parsed = urlsplit(base_url) if isinstance(base_url, str) else None
    if (
        parsed is None
        or parsed.scheme != "http"
        or parsed.hostname != "100.64.0.1"
        or parsed.port != 8080
        or parsed.path not in ("", "/")
        or parsed.query
        or parsed.fragment
        or parsed.username
        or parsed.password
    ):
        raise BenchError("base_url must be exactly the lab-only http://100.64.0.1:8080 service")
    read_path = plan.get("read_path")
    if not isinstance(read_path, str) or not (
        read_path == "/api/catalog.json" or PASSAGE_PATH.fullmatch(read_path)
    ):
        raise BenchError("read_path must be /api/catalog.json or one exact passage JSON path")

    runner = canonical_file(plan.get("runner"), "runner")
    if os.access(runner, os.X_OK) is False:
        raise BenchError("runner must be executable")
    for name, value, pattern in (
        ("tap", plan.get("tap"), r"^[A-Za-z0-9_.-]{1,15}$"),
        ("guest_ipv4", plan.get("guest_ipv4"), r"^10(?:\.(?:[0-9]{1,3})){3}$"),
        ("gateway_ipv4", plan.get("gateway_ipv4"), r"^10(?:\.(?:[0-9]{1,3})){3}$"),
    ):
        if not isinstance(value, str) or not re.fullmatch(pattern, value):
            raise BenchError(f"invalid {name}")
    for name, low, high in (
        ("prefix", 1, 32), ("cpus", 1, 16), ("ready_timeout_seconds", 10, 600),
        ("idle_seconds", 5, 600), ("latency_requests", 5, 500),
        ("throughput_requests", 10, 5000), ("request_timeout_seconds", 1, 60),
    ):
        value = plan.get(name)
        if not isinstance(value, int) or isinstance(value, bool) or not low <= value <= high:
            raise BenchError(f"{name} must be an integer from {low} through {high}")
    memory = plan.get("memory")
    if not isinstance(memory, str) or not re.fullmatch(r"(?:512|768|1024|1536|2048)MiB", memory):
        raise BenchError("memory must be one of 512, 768, 1024, 1536, or 2048 MiB")
    concurrency = plan.get("concurrency")
    if (
        not isinstance(concurrency, list)
        or not concurrency
        or any(not isinstance(n, int) or isinstance(n, bool) or not 1 <= n <= 16 for n in concurrency)
        or len(set(concurrency)) != len(concurrency)
    ):
        raise BenchError("concurrency must contain unique integers from 1 through 16")
    prefix = plan["prefix"]
    if not 1 <= prefix <= 32:
        raise BenchError("prefix must be from 1 through 32")

    pdf_path = plan.get("pdf_request_file")
    pdf_bytes = None
    pdf_digest = None
    if pdf_path is not None:
        pdf_file = canonical_file(pdf_path, "pdf_request_file")
        if not below(pdf_file, root) or pdf_file.stat().st_mode & 0o077:
            raise BenchError("pdf_request_file must be private and inside lab_root")
        pdf_bytes = pdf_file.read_bytes()
        if not 1 <= len(pdf_bytes) <= MAX_PDF_REQUEST_BYTES:
            raise BenchError("pdf_request_file must be 1..20 KiB")
        try:
            request = json.loads(pdf_bytes)
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            raise BenchError("pdf_request_file must contain JSON") from error
        if not isinstance(request, dict):
            raise BenchError("pdf_request_file must contain a JSON object")
        pdf_digest = hashlib.sha256(pdf_bytes).hexdigest()

    resolved = dict(plan)
    resolved.update({
        "_lab_root": root,
        "_state_dir": state,
        "_guest_elf": guest,
        "_snapshot_dir": snapshot,
        "_manifest_sha256": actual_manifest,
        "_runner": runner,
        "_pdf_bytes": pdf_bytes,
        "_pdf_sha256": pdf_digest,
    })
    return plan, hashlib.sha256(raw).hexdigest(), resolved


def request_url(base_url: str, path: str, body: bytes | None, timeout: int) -> tuple[int, int, str, bytes | None, bytes | None]:
    method = "POST" if body is not None else "GET"
    headers = {"Accept-Encoding": "identity", "Connection": "close"}
    if body is not None:
        headers["Content-Type"] = "application/json"
    request = Request(base_url.rstrip("/") + path, data=body, headers=headers, method=method)
    started = time.perf_counter_ns()
    with urlopen(request, timeout=timeout) as response:
        if response.status != 200:
            raise BenchError(f"HTTP {method} {path} returned {response.status}")
        content_type = response.headers.get_content_type()
        prefix = bytearray()
        tail = bytearray()
        size = 0
        while True:
            chunk = response.read(64 * 1024)
            if not chunk:
                break
            size += len(chunk)
            limit = MAX_PDF_BYTES if body is not None else MAX_GET_BYTES
            if size > limit:
                raise BenchError(f"HTTP {method} {path} exceeded the {limit}-byte safety limit")
            if len(prefix) < 8:
                prefix.extend(chunk[: 8 - len(prefix)])
            tail.extend(chunk)
            if len(tail) > 2048:
                del tail[:-2048]
        elapsed = (time.perf_counter_ns() - started) / 1_000_000
    return response.status, size, content_type, bytes(prefix), bytes(tail), elapsed


def percentile(values: list[float], n: int) -> float | None:
    if not values:
        return None
    ordered = sorted(values)
    rank = max(1, math.ceil(len(ordered) * n / 100))
    return ordered[rank - 1]


def process_group_metrics(group_id: int) -> tuple[int, float]:
    page_size = os.sysconf("SC_PAGE_SIZE")
    total_rss = 0
    total_ticks = 0
    proc = Path("/proc")
    try:
        entries = list(proc.iterdir())
    except OSError:
        return 0, 0.0
    for entry in entries:
        if not entry.name.isdigit():
            continue
        pid = int(entry.name)
        try:
            if os.getpgid(pid) != group_id:
                continue
            stat = (entry / "stat").read_text(encoding="ascii")
            fields = stat[stat.rfind(")") + 2 :].split()
            if len(fields) < 22:
                continue
            ticks = int(fields[11]) + int(fields[12])
            statm = (entry / "statm").read_text(encoding="ascii").split()
            rss_pages = int(statm[1]) if len(statm) > 1 else int(fields[21])
            total_ticks += ticks
            total_rss += rss_pages * page_size
        except (OSError, ProcessLookupError, PermissionError, ValueError, IndexError):
            continue
    hz = os.sysconf("SC_CLK_TCK")
    return total_rss, total_ticks / hz


def capture_environment() -> dict[str, Any]:
    cpu_model = None
    try:
        for line in Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines():
            if line.lower().startswith(("model name", "hardware")):
                cpu_model = line.split(":", 1)[-1].strip()
                break
    except OSError:
        pass
    return {
        "platform": platform.platform(),
        "kernel": platform.release(),
        "machine": platform.machine(),
        "cpu_model": cpu_model,
        "logical_cpus": os.cpu_count(),
        "python": platform.python_version(),
    }


def wait_ready(process: subprocess.Popen[bytes], base_url: str, path: str, timeout: int, request_timeout: int) -> tuple[float, int]:
    started = time.perf_counter()
    deadline = started + timeout
    attempts = 0
    while time.perf_counter() < deadline:
        if process.poll() is not None:
            raise BenchError("Uhyve runner exited before the Reader service became ready")
        attempts += 1
        try:
            status, size, content_type, _, _, _ = request_url(base_url, path, None, min(request_timeout, 2))
            if status == 200 and content_type == "application/json" and size > 0:
                return time.perf_counter() - started, attempts
        except (OSError, URLError, BenchError, TimeoutError):
            time.sleep(0.25)
    raise BenchError(f"Reader service was not ready after {timeout} seconds ({attempts} probes)")


def sample_idle(process: subprocess.Popen[bytes], seconds: int) -> dict[str, Any]:
    samples = []
    started = time.perf_counter()
    deadline = started + seconds
    while time.perf_counter() < deadline:
        if process.poll() is not None:
            raise BenchError("Uhyve runner exited during idle sampling")
        rss, cpu = process_group_metrics(process.pid)
        samples.append((time.perf_counter(), rss, cpu))
        time.sleep(min(1.0, max(0, deadline - time.perf_counter())))
    if len(samples) < 2:
        raise BenchError("idle sampling produced fewer than two samples")
    elapsed = samples[-1][0] - samples[0][0]
    cpu_delta = max(0.0, samples[-1][2] - samples[0][2])
    rss_values = [item[1] for item in samples]
    return {
        "duration_seconds": round(elapsed, 6),
        "samples": len(samples),
        "host_process_group_rss_median_bytes": int(percentile([float(x) for x in rss_values], 50) or 0),
        "host_process_group_rss_peak_bytes": max(rss_values),
        "host_process_group_cpu_seconds": round(cpu_delta, 6),
        "host_process_group_cpu_percent_one_core": round(cpu_delta / elapsed * 100, 3) if elapsed > 0 else None,
        "measurement_scope": "Uhyve host process group; RSS includes guest memory resident on host",
    }


def run_latency(plan: dict[str, Any]) -> dict[str, Any]:
    count = plan["latency_requests"]
    samples = []
    bytes_read = 0
    for _ in range(count):
        status, size, content_type, _, _, elapsed = request_url(
            plan["base_url"], plan["read_path"], None, plan["request_timeout_seconds"]
        )
        if status != 200 or content_type != "application/json":
            raise BenchError("Reader passage probe did not return application/json")
        samples.append(elapsed)
        bytes_read += size
    return {
        "path": plan["read_path"],
        "samples": count,
        "mean_ms": round(sum(samples) / len(samples), 3),
        "min_ms": round(min(samples), 3),
        "max_ms": round(max(samples), 3),
        "p50_ms": round(percentile(samples, 50) or 0.0, 3),
        "p90_ms": round(percentile(samples, 90) or 0.0, 3),
        "p95_ms": round(percentile(samples, 95) or 0.0, 3),
        "p99_ms": round(percentile(samples, 99) or 0.0, 3),
        "total_response_bytes": bytes_read,
    }


def run_throughput(plan: dict[str, Any]) -> list[dict[str, Any]]:
    output = []
    total = plan["throughput_requests"]
    for concurrency in plan["concurrency"]:
        started = time.perf_counter()
        with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as pool:
            results = list(pool.map(
                lambda _: request_url(
                    plan["base_url"], plan["read_path"], None, plan["request_timeout_seconds"]
                ),
                range(total),
            ))
        elapsed = time.perf_counter() - started
        sizes = [result[1] for result in results]
        latencies = [result[5] for result in results]
        if any(result[0] != 200 or result[2] != "application/json" for result in results):
            raise BenchError("throughput probe received a non-JSON or non-200 response")
        bytes_total = sum(sizes)
        output.append({
            "concurrency": concurrency,
            "requests": total,
            "elapsed_seconds": round(elapsed, 6),
            "requests_per_second": round(total / elapsed, 3) if elapsed else None,
            "response_bytes_total": bytes_total,
            "response_mib_per_second": round(bytes_total / (1024 * 1024) / elapsed, 3) if elapsed else None,
            "latency_p50_ms": round(percentile(latencies, 50) or 0.0, 3),
            "latency_p95_ms": round(percentile(latencies, 95) or 0.0, 3),
        })
    return output


def run_pdf(plan: dict[str, Any]) -> dict[str, Any] | None:
    body = plan["_pdf_bytes"]
    if body is None:
        return None
    iterations = plan.get("pdf_iterations", 1)
    if not isinstance(iterations, int) or isinstance(iterations, bool) or not 1 <= iterations <= 10:
        raise BenchError("pdf_iterations must be an integer from 1 through 10")
    samples = []
    sizes = []
    for _ in range(iterations):
        status, size, content_type, prefix, tail, elapsed = request_url(
            plan["base_url"], "/api/print/v1/render", body, plan["request_timeout_seconds"]
        )
        if status != 200 or content_type != "application/pdf" or not prefix.startswith(b"%PDF-") or b"%%EOF" not in tail:
            raise BenchError("PDF render did not return a valid bounded application/pdf response")
        samples.append(elapsed)
        sizes.append(size)
    return {
        "route": "/api/print/v1/render",
        "request_sha256": plan["_pdf_sha256"],
        "samples": iterations,
        "mean_ms": round(sum(samples) / len(samples), 3),
        "p50_ms": round(percentile(samples, 50) or 0.0, 3),
        "p95_ms": round(percentile(samples, 95) or 0.0, 3),
        "pdf_bytes": sizes,
    }


def output_dir(path: Path, root: Path) -> Path:
    if path.exists() or path.is_symlink():
        raise BenchError("output directory must be new")
    parent = path.parent.resolve(strict=True)
    target = parent / path.name
    if not below(target, root):
        raise BenchError("output directory must be inside lab_root")
    os.mkdir(target, 0o700)
    return target


def run(args: argparse.Namespace) -> int:
    plan_path = Path(args.plan)
    plan, plan_digest, resolved = load_plan(plan_path)
    root: Path = resolved["_lab_root"]
    out = output_dir(Path(args.out), root)
    log_path = out / "uhyve.log"
    uhyve = os.environ.get("UHYVE_BIN")
    if not uhyve or not Path(uhyve).is_file() or not os.access(uhyve, os.X_OK):
        raise BenchError("UHYVE_BIN must name the executable Uhyve binary")
    if not Path("/dev/kvm").exists() or not os.access("/dev/kvm", os.R_OK | os.W_OK):
        raise BenchError("read/write access to /dev/kvm is required")
    if Path(plan["tap"]).name != plan["tap"]:
        raise BenchError("invalid TAP name")
    prefix = plan["prefix"]

    command = [
        str(resolved["_runner"]), str(resolved["_guest_elf"]),
        "--storage-dir", str(resolved["_snapshot_dir"]),
        "--state-dir", str(resolved["_state_dir"]),
        "--manifest-sha256", resolved["_manifest_sha256"],
        "--tap", plan["tap"], "--ip", plan["guest_ipv4"],
        "--prefix", str(prefix), "--gateway", plan["gateway_ipv4"],
        "--memory", plan["memory"], "--cpus", str(plan["cpus"]),
    ]

    report: dict[str, Any] = {
        "schema": SCHEMA,
        "backend": "hermit",
        "profile": "hermit-lab",
        "status": "running",
        "started_at_utc": datetime.now(timezone.utc).isoformat(),
        "plan_sha256": plan_digest,
        "workload_sha256": hashlib.sha256(json.dumps({
            "read_path": plan["read_path"],
            "latency_requests": plan["latency_requests"],
            "throughput_requests": plan["throughput_requests"],
            "concurrency": plan["concurrency"],
            "pdf_request_sha256": resolved["_pdf_sha256"],
        }, sort_keys=True, separators=(",", ":")).encode()).hexdigest(),
        "artifacts": {
            "guest_elf_sha256": sha256_file(resolved["_guest_elf"]),
            "snapshot_manifest_sha256": resolved["_manifest_sha256"],
        },
        "environment": capture_environment(),
        "configuration": {
            "tap": plan["tap"], "guest_ipv4": plan["guest_ipv4"],
            "prefix": prefix, "gateway_ipv4": plan["gateway_ipv4"],
            "memory": plan["memory"], "cpus": plan["cpus"],
            "base_url": plan["base_url"], "read_path": plan["read_path"],
        },
        "metrics": {},
    }
    process = None
    start = time.perf_counter()
    try:
        with log_path.open("xb") as log:
            process = subprocess.Popen(
                command,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
                env={**os.environ, "UHYVE_BIN": uhyve},
            )
            boot_seconds, probes = wait_ready(
                process, plan["base_url"], plan["read_path"],
                plan["ready_timeout_seconds"], plan["request_timeout_seconds"],
            )
            report["metrics"]["boot_to_reader_api_ready_seconds"] = round(boot_seconds, 6)
            report["metrics"]["ready_probes"] = probes
            report["metrics"]["idle"] = sample_idle(process, plan["idle_seconds"])
            report["metrics"]["reading_latency"] = run_latency(resolved)
            report["metrics"]["throughput"] = run_throughput(resolved)
            report["metrics"]["pdf"] = run_pdf(resolved)
            report["status"] = "complete"
    except BaseException as error:
        report["status"] = "failed"
        report["error"] = str(error)
        if isinstance(error, KeyboardInterrupt):
            report["error"] = "interrupted"
    finally:
        if process is not None and process.poll() is None:
            try:
                os.killpg(process.pid, signal.SIGTERM)
                process.wait(timeout=10)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass
        report["finished_at_utc"] = datetime.now(timezone.utc).isoformat()
        report["wall_seconds"] = round(time.perf_counter() - start, 6)
        report_path = out / "report.json"
        with report_path.open("x", encoding="utf-8") as destination:
            json.dump(report, destination, indent=2, sort_keys=True)
            destination.write("\n")
    print(json.dumps({"status": report["status"], "report": str(out / "report.json")}))
    return 0 if report["status"] == "complete" else 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    run_parser = sub.add_parser("run", help="launch one disposable Hermit guest and measure it")
    run_parser.add_argument("--plan", required=True, help="private JSON benchmark plan")
    run_parser.add_argument("--out", required=True, help="new directory below plan lab_root")
    args = parser.parse_args()
    try:
        return run(args)
    except BenchError as error:
        print(json.dumps({"status": "rejected", "error": str(error)}), file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
