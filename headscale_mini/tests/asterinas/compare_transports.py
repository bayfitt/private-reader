"""Match the ordered responses from two independent, successful Android labs."""
import json
import math
from pathlib import Path
import statistics
import sys


def require(ok, message):
    if not ok:
        raise ValueError(message)


def summary(samples):
    durations = [s["elapsed_ms"] for s in samples]
    require(all(type(t) is int and t >= 0 for t in durations), "invalid timing data")
    warm = durations[4:36]
    return dict(warm_count=len(warm), warm_p50_ms=statistics.median(warm),
                warm_p95_ms=sorted(warm)[math.ceil(.95 * len(warm)) - 1],
                catalog_ms=sum(durations[36:]))


def compare(wifi, direct, arti):
    require(wifi["mode"] == "wifi" and wifi["live_tor"]
            and not wifi["external_data_path_tested"], "wrong WireGuard lab")
    require(any(c["name"] == "nat-wan" and c["transport"] == "IPv4"
                and c["udp_delta"]["delayed_frames"] > 0 for c in wifi["cases"]),
            "missing delayed WireGuard case")
    ref = arti["reference"]
    require(ref["manifest_sha256"] == wifi["manifest_pin"], "different snapshots")
    require(arti["all_responses_equal"] is True, "unverified onion results")
    order = list(range(4)) * 9 + list(range(4, 10))
    require(len(ref["payloads"]) == 10 and
            direct["verified"] == arti["verified"] == len(order), "incomplete inputs")
    for n, (i, wg, tor) in enumerate(zip(order, direct["samples"], arti["samples"], strict=True)):
        body = ref["payloads"][i]
        require(wg["index"] == tor["index"] == body["index"] == i
                and wg["sha256"] == body["sha256"]
                and wg["bytes"] == tor["bytes"] == body["size"],
                f"response {n} differs between paths")
    return dict(manifest_sha256=wifi["manifest_pin"], matched_responses=len(order),
                catalog_bytes=sum(p["size"] for p in ref["payloads"][4:]),
                wireguard_simulated=dict(added_rtt_ms=direct["added_one_way_ms"] * 2,
                                         **summary(direct["samples"])),
                arti_live=dict(cold_first_read_ms=arti["cold_first_read_ms"],
                               **summary(arti["samples"])))


if __name__ == "__main__":
    wifi_dir, arti_dir = map(Path, sys.argv[1:])
    reports = [json.loads(path.read_text()) for path in
               (wifi_dir / "result.json", wifi_dir / "wireguard-timing.json",
                arti_dir / "result.json")]
    print(json.dumps(compare(*reports), indent=2))
