use anyhow::{anyhow, Result};
use serde_json::{json, Value};

const JANK_THRESHOLD_NS: i64 = 16_666_667;

/// Parse `dumpsys gfxinfo <package> framestats` output.
///
/// Raw frame rows are preferred for percentiles. When they are absent or contain no
/// usable rows, the aggregate values printed by `dumpsys gfxinfo` are used instead.
pub fn frames(text: &str) -> Result<Value> {
    let summary = parse_frame_summary(text);
    let samples = parse_raw_frame_durations(text);

    if !samples.is_empty() {
        let mut sorted = samples;
        sorted.sort_by(f64::total_cmp);
        let total = summary.total.unwrap_or(sorted.len() as u64);
        let janky = summary.janky.unwrap_or_else(|| {
            sorted
                .iter()
                .filter(|duration_ms| **duration_ms > JANK_THRESHOLD_NS as f64 / 1_000_000.0)
                .count() as u64
        });

        return Ok(json!({
            "total": total,
            "janky": janky,
            "p50_ms": percentile(&sorted, 50),
            "p90_ms": percentile(&sorted, 90),
            "p95_ms": percentile(&sorted, 95),
            "p99_ms": percentile(&sorted, 99),
            "frame_samples": sorted.len() as u64,
            "source": "framestats",
        }));
    }

    if summary.total == Some(0) {
        return Ok(
            json!({"total":0,"frame_samples":0,"janky":0,"source":"idle","p50_ms":null,"p90_ms":null,"p95_ms":null,"p99_ms":null}),
        );
    }

    let total = summary
        .total
        .ok_or_else(|| anyhow!("no gfxinfo frame summary or usable framestats rows found"))?;
    Ok(json!({
        "total": total,
        "janky": summary.janky.unwrap_or(0),
        "p50_ms": summary.p50_ms,
        "p90_ms": summary.p90_ms,
        "p95_ms": summary.p95_ms,
        "p99_ms": summary.p99_ms,
        "frame_samples": total,
        "source": "summary",
    }))
}

#[derive(Default)]
struct FrameSummary {
    total: Option<u64>,
    janky: Option<u64>,
    p50_ms: Option<f64>,
    p90_ms: Option<f64>,
    p95_ms: Option<f64>,
    p99_ms: Option<f64>,
}

fn parse_frame_summary(text: &str) -> FrameSummary {
    let mut summary = FrameSummary::default();
    let mut found_total = false;

    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("total frames rendered") {
            if found_total {
                break;
            }
            summary.total = number_after_colon(line).and_then(as_u64);
            found_total = true;
            continue;
        }
        if !found_total {
            continue;
        }
        if lower.contains("profile data") || line.trim_start().starts_with("---") {
            break;
        }
        if lower.contains("janky frames") && !lower.contains("legacy") {
            if summary.janky.is_none() {
                summary.janky = number_after_colon(line).and_then(as_u64);
            }
        } else if lower.contains("50th percentile") && summary.p50_ms.is_none() {
            summary.p50_ms = number_after_colon(line);
        } else if lower.contains("90th percentile") && summary.p90_ms.is_none() {
            summary.p90_ms = number_after_colon(line);
        } else if lower.contains("95th percentile") && summary.p95_ms.is_none() {
            summary.p95_ms = number_after_colon(line);
        } else if lower.contains("99th percentile") && summary.p99_ms.is_none() {
            summary.p99_ms = number_after_colon(line);
        }
    }

    summary
}

fn parse_raw_frame_durations(text: &str) -> Vec<f64> {
    let lines: Vec<&str> = text.lines().collect();
    let mut durations_ms = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let Some((flags_index, intended_index, completed_index)) = frame_header_indices(line)
        else {
            continue;
        };
        let max_index = flags_index.max(intended_index).max(completed_index);

        for row in lines.iter().skip(index + 1) {
            let row = row.trim();
            if row.starts_with("---") || frame_header_indices(row).is_some() {
                break;
            }
            if row.is_empty() {
                continue;
            }
            let columns: Vec<&str> = if row.contains(',') {
                row.split(',').map(str::trim).collect()
            } else {
                row.split_whitespace().collect()
            };
            if columns.len() <= max_index {
                break;
            }
            let (Some(intended), Some(completed)) = (
                parse_i64(columns[intended_index]),
                parse_i64(columns[completed_index]),
            ) else {
                if row.contains(',') {
                    continue;
                }
                break;
            };
            let Some(flags) = parse_flags(columns[flags_index]) else {
                if row.contains(',') {
                    continue;
                }
                break;
            };
            if flags != 0 {
                continue;
            }
            // Android uses negative values and Long.MAX_VALUE for unavailable timestamps.
            if intended <= 0 || completed <= 0 || intended == i64::MAX || completed == i64::MAX {
                continue;
            }
            let duration_ns = completed.saturating_sub(intended);
            if duration_ns <= 0 || duration_ns == i64::MAX {
                continue;
            }
            durations_ms.push(duration_ns as f64 / 1_000_000.0);
        }
    }
    durations_ms
}

fn frame_header_indices(line: &str) -> Option<(usize, usize, usize)> {
    let columns: Vec<&str> = if line.contains(',') {
        line.split(',').map(str::trim).collect()
    } else {
        line.split_whitespace().collect()
    };
    let flags = columns
        .iter()
        .position(|column| column.eq_ignore_ascii_case("Flags"))?;
    let intended = columns
        .iter()
        .position(|column| column.eq_ignore_ascii_case("IntendedVsync"))?;
    let completed = columns
        .iter()
        .position(|column| column.eq_ignore_ascii_case("FrameCompleted"))?;
    Some((flags, intended, completed))
}

fn percentile(sorted: &[f64], percentile: usize) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    // Nearest-rank percentiles keep the result tied to an observed frame duration.
    let rank = (sorted.len() * percentile).div_ceil(100).max(1);
    sorted.get(rank - 1).copied()
}

fn number_after_colon(line: &str) -> Option<f64> {
    let value = line.split_once(':')?.1.trim();
    let token = value.split_whitespace().next()?;
    let cleaned = token.trim_start_matches(['>', '<']).replace(',', "");
    let numeric: String = cleaned
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    if numeric.is_empty() {
        None
    } else {
        numeric.parse().ok()
    }
}

fn as_u64(value: f64) -> Option<u64> {
    (value.is_finite() && value >= 0.0 && value.fract() == 0.0).then_some(value as u64)
}

fn parse_i64(value: &str) -> Option<i64> {
    value.trim().parse().ok()
}

fn parse_flags(value: &str) -> Option<i64> {
    let value = value.trim();
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16).ok()
    } else {
        value.parse().ok()
    }
}

/// Parse app PSS and native heap usage from `dumpsys meminfo` output, in KiB.
pub fn memory(text: &str) -> Result<Value> {
    let lines: Vec<&str> = text.lines().collect();
    let app_summary_start = lines
        .iter()
        .position(|line| line.to_ascii_lowercase().contains("app summary"));

    let mut summary_total = None;
    let mut summary_native_heap = None;
    if let Some(start) = app_summary_start {
        for line in &lines[start + 1..] {
            let lower = line.to_ascii_lowercase();
            if lower.contains("native heap") {
                summary_native_heap = number_after_colon(line).and_then(as_u64);
            } else if lower.trim_start().starts_with("total:") {
                summary_total = number_after_colon(line).and_then(as_u64);
            }
        }
    }

    let total_pss = summary_total
        .or_else(|| find_colon_metric(&lines, "total pss"))
        .or_else(|| find_table_metric(&lines, "total"));
    let native_heap = summary_native_heap
        .or_else(|| find_colon_metric(&lines, "native heap"))
        .or_else(|| find_table_metric(&lines, "native heap"));

    let total_pss_kib = total_pss.ok_or_else(|| anyhow!("meminfo total PSS was not found"))?;
    let native_heap_kib =
        native_heap.ok_or_else(|| anyhow!("meminfo native heap PSS was not found"))?;
    Ok(json!({
        "total_pss_kib": total_pss_kib,
        "native_heap_kib": native_heap_kib,
    }))
}

fn find_colon_metric(lines: &[&str], label: &str) -> Option<u64> {
    lines.iter().find_map(|line| {
        let (name, _) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case(label) {
            number_after_colon(line).and_then(as_u64)
        } else {
            None
        }
    })
}

fn find_table_metric(lines: &[&str], label: &str) -> Option<u64> {
    lines.iter().find_map(|line| {
        let trimmed = line.trim_start();
        if !trimmed.to_ascii_lowercase().starts_with(label) {
            return None;
        }
        let after_label = trimmed.get(label.len()..)?.trim_start();
        let numeric = after_label.split_whitespace().next()?.replace(',', "");
        numeric.parse().ok()
    })
}

/// Read utime and stime (Linux `/proc/<pid>/stat` fields 14 and 15).
pub fn cpu(text: &str) -> Result<(u64, u64)> {
    let closing_paren = text
        .rfind(')')
        .ok_or_else(|| anyhow!("proc stat command name is unterminated"))?;
    let rest = text[closing_paren + 1..].trim();
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // The first token is field 3 (state); fields 14 and 15 are offsets 11 and 12.
    let utime = fields
        .get(11)
        .ok_or_else(|| anyhow!("proc stat is missing utime"))?
        .parse::<u64>()?;
    let stime = fields
        .get(12)
        .ok_or_else(|| anyhow!("proc stat is missing stime"))?
        .parse::<u64>()?;
    Ok((utime, stime))
}

/// Detect app crashes in threadtime logcat output without returning log contents.
pub fn crashes(text: &str, package: &str, pid: u32) -> Value {
    let mut markers: Vec<&'static str> = Vec::new();
    let mut target_tombstone_context = 0usize;
    let package = package.trim();

    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        let package_match =
            !package.is_empty() && contains_identity(&lower, &package.to_ascii_lowercase());
        let package_process_marker = package_match
            && (lower.contains("process:") || lower.contains("cmdline:") || lower.contains(">>>"));
        let line_pid = threadtime_pid(line);

        if lower.contains(">>>") {
            // A tombstone dump identifies the crashing process with `>>> name <<<`.
            target_tombstone_context = if package_process_marker { 100 } else { 0 };
        } else {
            target_tombstone_context = target_tombstone_context.saturating_sub(1);
        }
        let process_line_match = package_process_marker
            && lower.contains("process:")
            && (lower.contains(&format!("pid: {pid}")) || line_pid == Some(pid));
        let related = line_pid == Some(pid)
            || process_line_match
            || package_process_marker
            || target_tombstone_context > 0;
        if !related {
            continue;
        }

        if lower.contains("panicked at") || lower.contains("rust panic") {
            push_marker(&mut markers, "rust_panic");
        }
        if lower.contains("fatal exception") && lower.contains("androidruntime") {
            push_marker(&mut markers, "android_fatal_exception");
        }
        if lower.contains("debug")
            && (lower.contains("tombstone")
                || lower.contains(">>>")
                || lower.contains("*** ***")
                || lower.contains("backtrace:"))
        {
            push_marker(&mut markers, "debug_tombstone");
        }
        if lower.contains("sigsegv") || lower.contains("signal 11") {
            push_marker(&mut markers, "sigsegv");
        }
    }

    json!({ "detected": !markers.is_empty(), "markers": markers })
}

fn push_marker(markers: &mut Vec<&'static str>, marker: &'static str) {
    if !markers.contains(&marker) {
        markers.push(marker);
    }
}

fn threadtime_pid(line: &str) -> Option<u32> {
    line.split_whitespace().nth(2)?.parse().ok()
}

fn contains_identity(line: &str, identity: &str) -> bool {
    if identity.is_empty() {
        return false;
    }
    line.match_indices(identity).any(|(start, _)| {
        let end = start + identity.len();
        let is_identity_character = |character: char| {
            character.is_ascii_alphanumeric() || character == '_' || character == '.'
        };
        let left_matches = match line[..start].chars().next_back() {
            Some(character) => !is_identity_character(character),
            None => true,
        };
        let right_matches = match line[end..].chars().next() {
            Some(character) => !is_identity_character(character),
            None => true,
        };
        left_matches && right_matches
    })
}

#[cfg(test)]
mod tests {
    use super::{cpu, crashes, frames, memory};
    use serde_json::json;

    #[test]
    fn raw_framestats_use_only_unflagged_valid_rows() {
        let input = "Total frames rendered: 6\nJanky frames: 1 (16.67%)\nFlags,IntendedVsync,FrameCompleted\n0,1000000000,1010000000\n0,2000000000,2020000000\n1,3000000000,3990000000\n0,-1,4100000000\n0,5000000000,5000000000\n0,6000000000,6040000000\n0,7000000000,7040000000\n";
        let actual = frames(input).unwrap();
        assert_eq!(actual["total"], 6);
        assert_eq!(actual["janky"], 1);
        assert_eq!(actual["p50_ms"], 20.0);
        assert_eq!(actual["p90_ms"], 40.0);
        assert_eq!(actual["p95_ms"], 40.0);
        assert_eq!(actual["p99_ms"], 40.0);
        assert_eq!(actual["frame_samples"], 4);
        assert_eq!(actual["source"], "framestats");
    }

    #[test]
    fn frame_summary_is_used_when_raw_rows_are_absent() {
        let input = "Total frames rendered: 9\nJanky frames: 2 (22.22%)\n50th percentile: 16ms\n90th percentile: 34ms\n95th percentile: 40ms\n99th percentile: 45ms\nProfile data in ms:\nTotal frames rendered: 99\nJanky frames (legacy): 98\nJanky frames: 97\n";
        assert_eq!(
            frames(input).unwrap(),
            json!({
                "total": 9,
                "janky": 2,
                "p50_ms": 16.0,
                "p90_ms": 34.0,
                "p95_ms": 40.0,
                "p99_ms": 45.0,
                "frame_samples": 9,
                "source": "summary"
            })
        );
    }

    #[test]
    fn idle_is_not_a_fast_frame() {
        let value = frames("Total frames rendered: 0\nJanky frames: 0\n").unwrap();
        assert_eq!(value["total"], 0);
        assert!(value["p95_ms"].is_null());
    }

    #[test]
    fn raw_framestats_sections_are_combined() {
        let input = "Total frames rendered: 2\n---PROFILEDATA---\nFlags,IntendedVsync,FrameCompleted\n0,1000000000,1010000000\n---PROFILEDATA---\nFlags,IntendedVsync,FrameCompleted\n0,2000000000,2020000000\n---PROFILEDATA---\n";
        let actual = frames(input).unwrap();
        assert_eq!(actual["frame_samples"], 2);
        assert_eq!(actual["p50_ms"], 10.0);
        assert_eq!(actual["p90_ms"], 20.0);
        assert_eq!(actual["janky"], 1);
    }

    #[test]
    fn memory_reads_app_summary_values() {
        let input = "App Summary\n                       Pss(KB)\nJava Heap: 1,234\nNative Heap: 5,678\nCode: 99\nTOTAL: 7,011\n";
        assert_eq!(
            memory(input).unwrap(),
            json!({ "total_pss_kib": 7011, "native_heap_kib": 5678 })
        );
    }

    #[test]
    fn memory_reads_detailed_pss_rows() {
        let input = "                   Pss  Private Dirty\nNative Heap        4096  4000\nDalvik Heap        2000  1900\nTOTAL PSS:         8000\n";
        assert_eq!(
            memory(input).unwrap(),
            json!({ "total_pss_kib": 8000, "native_heap_kib": 4096 })
        );
    }

    #[test]
    fn cpu_handles_spaces_and_parentheses_in_comm() {
        let input = "123 (reader process (gpu)) R 1 2 3 4 5 6 7 8 9 10 149 257 0 0";
        assert_eq!(cpu(input).unwrap(), (149, 257));
    }

    #[test]
    fn crashes_return_only_static_markers_and_ignore_other_pids() {
        let input = "12-14 10:00:00.000  444  444 E AndroidRuntime: FATAL EXCEPTION: main\n12-14 10:00:00.001  444  444 W System.err: thread 'main' panicked at src/lib.rs:1:2\n12-14 10:00:00.002  555  555 E AndroidRuntime: FATAL EXCEPTION: unrelated com.example.reader\n";
        assert_eq!(
            crashes(input, "com.example.reader", 444),
            json!({ "detected": true, "markers": ["android_fatal_exception", "rust_panic"] })
        );
        assert_eq!(
            crashes(
                "12-14 10:00:00.000  555  555 E DEBUG: signal 11 SIGSEGV",
                "com.example.reader",
                444
            ),
            json!({ "detected": false, "markers": [] })
        );
    }

    #[test]
    fn tombstones_are_associated_with_the_named_package() {
        let input = "12-14 10:00:00.000  10  10 E DEBUG: >>> com.example.reader <<<\n12-14 10:00:00.001  10  10 E DEBUG: signal 11 (SIGSEGV)\n";
        assert_eq!(
            crashes(input, "com.example.reader", 444),
            json!({ "detected": true, "markers": ["debug_tombstone", "sigsegv"] })
        );
    }
}
