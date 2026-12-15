//! Parser for `simpleperf stat --per-thread --csv` output used by reader-lab.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

const EVENTS: [&str; 5] = [
    "cpu-cycles",
    "instructions",
    "task-clock",
    "context-switches",
    "page-faults",
];

#[derive(Default)]
struct ThreadCounters {
    name: String,
    cycles: u64,
    instructions: u64,
    clock_ms: f64,
    context_switches: u64,
    page_faults: u64,
    seen: [bool; EVENTS.len()],
}

struct CounterRow {
    name: String,
    tid: u32,
    event_index: usize,
    integer_value: Option<u64>,
    clock_ms: Option<f64>,
}

/// Parse the complete output of `simpleperf stat --per-thread --csv` for `pid`.
/// Threads are ranked by summed CPU cycles, descending; ties use name then TID.
pub fn parse(text: &str, pid: u32) -> Result<Value> {
    let mut saw_header = false;
    let mut total_test_time_seconds = None;
    let mut threads: HashMap<u32, ThreadCounters> = HashMap::new();

    for (line_index, raw_line) in text.lines().enumerate() {
        let line_number = line_index + 1;
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }

        let mut fields =
            csv_fields(line).with_context(|| format!("invalid CSV at line {line_number}"))?;
        if is_header(&fields) {
            if saw_header || total_test_time_seconds.is_some() {
                bail!("unexpected repeated simpleperf header at line {line_number}");
            }
            saw_header = true;
            continue;
        }

        // simpleperf's CSV writer terminates records with a comma, producing
        // one empty final column on data and total-time rows.
        if line.ends_with(',') {
            fields.pop();
        }

        if fields
            .first()
            .is_some_and(|field| field.trim() == "Total test time")
        {
            if !saw_header {
                bail!("total test time precedes the simpleperf header at line {line_number}");
            }
            if total_test_time_seconds.is_some()
                || fields.len() != 3
                || fields[2].trim() != "seconds"
            {
                bail!("malformed or repeated total test time at line {line_number}");
            }
            let seconds = parse_finite_nonnegative(&fields[1], "total test time")
                .with_context(|| format!("invalid total test time at line {line_number}"))?;
            total_test_time_seconds = Some(seconds);
            continue;
        }

        if total_test_time_seconds.is_some() {
            bail!("unexpected data after total test time at line {line_number}");
        }
        if !saw_header {
            if line
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("warning")
            {
                bail!("simpleperf warning at line {line_number}: {}", line.trim());
            }
            bail!("unexpected output before the simpleperf header at line {line_number}");
        }
        if line
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("warning")
        {
            bail!("simpleperf warning at line {line_number}: {}", line.trim());
        }

        let row = parse_counter_row(&fields, pid)
            .with_context(|| format!("invalid counter row at line {line_number}"))?;
        let thread = threads.entry(row.tid).or_default();
        if thread.name.is_empty() {
            thread.name = row.name.clone();
        } else if thread.name != row.name {
            bail!(
                "thread TID {} changed name from {:?} to {:?} at line {line_number}",
                row.tid,
                thread.name,
                row.name
            );
        }
        if thread.seen[row.event_index] {
            bail!(
                "duplicate {} counter for TID {} at line {line_number}",
                EVENTS[row.event_index],
                row.tid
            );
        }
        thread.seen[row.event_index] = true;
        match row.event_index {
            0 => thread.cycles = row.integer_value.expect("integer event"),
            1 => thread.instructions = row.integer_value.expect("integer event"),
            2 => thread.clock_ms = row.clock_ms.expect("clock event"),
            3 => thread.context_switches = row.integer_value.expect("integer event"),
            4 => thread.page_faults = row.integer_value.expect("integer event"),
            _ => unreachable!("event index comes from EVENTS"),
        }
    }

    if !saw_header {
        bail!("missing simpleperf header");
    }
    let total_test_time_seconds =
        total_test_time_seconds.ok_or_else(|| anyhow::anyhow!("missing total test time"))?;

    for (tid, thread) in &threads {
        if let Some(missing_index) = thread.seen.iter().position(|seen| !seen) {
            bail!(
                "incomplete counters for TID {tid}: missing {}",
                EVENTS[missing_index]
            );
        }
    }

    let mut per_thread: Vec<(u32, ThreadCounters)> = threads.into_iter().collect();
    per_thread.sort_by(|(tid_a, a), (tid_b, b)| {
        b.cycles
            .cmp(&a.cycles)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| tid_a.cmp(tid_b))
    });

    let mut total_cycles = 0_u64;
    let mut total_instructions = 0_u64;
    let mut total_clock_ms = 0.0_f64;
    let mut total_context_switches = 0_u64;
    let mut total_page_faults = 0_u64;
    let mut ranked_threads = Vec::with_capacity(per_thread.len());

    for (index, (tid, thread)) in per_thread.into_iter().enumerate() {
        total_cycles = total_cycles
            .checked_add(thread.cycles)
            .ok_or_else(|| anyhow::anyhow!("CPU cycles total overflow"))?;
        total_instructions = total_instructions
            .checked_add(thread.instructions)
            .ok_or_else(|| anyhow::anyhow!("instructions total overflow"))?;
        total_clock_ms += thread.clock_ms;
        if !total_clock_ms.is_finite() {
            bail!("task-clock total overflow");
        }
        total_context_switches = total_context_switches
            .checked_add(thread.context_switches)
            .ok_or_else(|| anyhow::anyhow!("context-switches total overflow"))?;
        total_page_faults = total_page_faults
            .checked_add(thread.page_faults)
            .ok_or_else(|| anyhow::anyhow!("page-faults total overflow"))?;

        ranked_threads.push(json!({
            "rank": index + 1,
            "name": thread.name,
            "tid": tid,
            "clock_ms": thread.clock_ms,
            "cpu_cycles": thread.cycles,
            "instructions": thread.instructions,
            "ipc": ipc(thread.cycles, thread.instructions),
            "context_switches": thread.context_switches,
            "page_faults": thread.page_faults,
        }));
    }

    Ok(json!({
        "pid": pid,
        "test_time_seconds": total_test_time_seconds,
        "idle": ranked_threads.is_empty(),
        "ranked_by": "cpu_cycles_desc",
        "totals": {
            "clock_ms": total_clock_ms,
            "cpu_cycles": total_cycles,
            "instructions": total_instructions,
            "ipc": ipc(total_cycles, total_instructions),
            "context_switches": total_context_switches,
            "page_faults": total_page_faults,
        },
        "threads": ranked_threads,
    }))
}

fn is_header(fields: &[String]) -> bool {
    fields
        .first()
        .is_some_and(|field| field.trim() == "Performance counter statistics")
        && (fields.len() == 1 || (fields.len() == 2 && fields[1].is_empty()))
}

fn parse_counter_row(fields: &[String], expected_pid: u32) -> Result<CounterRow> {
    if fields.len() < 7 {
        bail!("expected thread name, PID, TID, value, event, rate, and rate unit");
    }

    // The final three fields are event, scaled rate, and rate unit. Taking the
    // PID/TID/value immediately before them also supports unquoted commas in
    // thread names, while csv_fields handles standards-compliant quoted names.
    let event_field_index = fields.len() - 3;
    let name = fields[..event_field_index - 3].join(",").trim().to_owned();
    if name.is_empty() {
        bail!("empty thread name");
    }

    let row_pid = parse_u32(&fields[event_field_index - 3], "PID")?;
    if row_pid != expected_pid {
        bail!("row PID {row_pid} does not match requested PID {expected_pid}");
    }
    let tid = parse_u32(&fields[event_field_index - 2], "TID")?;

    let event = fields[event_field_index].trim();
    let event_index = EVENTS
        .iter()
        .position(|known| *known == event)
        .ok_or_else(|| anyhow::anyhow!("unexpected event {event:?}"))?;

    let scaled_rate_index = fields.len() - 2;
    let rate_unit_index = fields.len() - 1;
    parse_finite_nonnegative(&fields[scaled_rate_index], "scaled rate")?;
    if fields[rate_unit_index].trim().is_empty() {
        bail!("empty scaled-rate unit");
    }

    let value_text = fields[event_field_index - 1].trim();
    let (integer_value, clock_ms) = match event_index {
        2 => {
            let number = value_text
                .strip_suffix("(ms)")
                .ok_or_else(|| anyhow::anyhow!("task-clock value must use milliseconds"))?;
            (None, Some(parse_finite_nonnegative(number, "task-clock")?))
        }
        _ => (Some(parse_u64(value_text, "counter value")?), None),
    };

    Ok(CounterRow {
        name,
        tid,
        event_index,
        integer_value,
        clock_ms,
    })
}

fn parse_u32(text: &str, label: &str) -> Result<u32> {
    parse_u64(text, label)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("{label} is out of range"))
}

fn parse_u64(text: &str, label: &str) -> Result<u64> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("{label} is not an unsigned integer: {text:?}");
    }
    text.parse::<u64>()
        .with_context(|| format!("{label} is out of range: {text:?}"))
}

fn parse_finite_nonnegative(text: &str, label: &str) -> Result<f64> {
    let text = text.trim();
    let value = text
        .parse::<f64>()
        .with_context(|| format!("{label} is not numeric: {text:?}"))?;
    if !value.is_finite() || value < 0.0 {
        bail!("{label} is not a finite nonnegative number: {text:?}");
    }
    Ok(value)
}

fn ipc(cycles: u64, instructions: u64) -> Option<f64> {
    (cycles != 0).then(|| instructions as f64 / cycles as f64)
}

fn csv_fields(line: &str) -> Result<Vec<String>> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    let mut after_quote = false;

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                    after_quote = true;
                }
            } else {
                field.push(ch);
            }
            continue;
        }

        if after_quote {
            if ch == ',' {
                fields.push(std::mem::take(&mut field));
                after_quote = false;
            } else {
                bail!("unexpected character after closing CSV quote");
            }
        } else if ch == ',' {
            fields.push(std::mem::take(&mut field));
        } else if ch == '"' {
            if !field.is_empty() {
                bail!("quote inside unquoted CSV field");
            }
            in_quotes = true;
        } else {
            field.push(ch);
        }
    }

    if in_quotes {
        bail!("unterminated quoted CSV field");
    }
    fields.push(field);
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::parse;
    use serde_json::Value;

    const SAMPLE: &str = "Performance counter statistics,\n\
\"Render,Thread\",1631,1655,200,cpu-cycles,2.0,GHz\n\
Render,worker,1631,1681,100,cpu-cycles,1.0,GHz\n\
Render,worker,1631,1681,50,instructions,2.0,cycles per instruction\n\
\"Render,Thread\",1631,1655,100,instructions,2.0,cycles per instruction\n\
Render,worker,1631,1681,1.5(ms),task-clock,0.1,cpus used\n\
\"Render,Thread\",1631,1655,2.5(ms),task-clock,0.2,cpus used\n\
Render,worker,1631,1681,3,context-switches,2.0,/sec\n\
\"Render,Thread\",1631,1655,4,context-switches,2.0,/sec\n\
Render,worker,1631,1681,1,page-faults,1.0,/sec\n\
\"Render,Thread\",1631,1655,2,page-faults,1.0,/sec\n\
Total test time,4.001498,seconds\n";

    #[test]
    fn groups_threads_sums_events_and_ranks_by_cycles() {
        let value = parse(SAMPLE, 1631).unwrap();
        assert_eq!(value["pid"], 1631);
        assert_eq!(value["test_time_seconds"], 4.001498);
        assert_eq!(value["idle"], false);
        assert_eq!(value["totals"]["cpu_cycles"], 300);
        assert_eq!(value["totals"]["instructions"], 150);
        assert_eq!(value["totals"]["clock_ms"], 4.0);
        assert_eq!(value["totals"]["ipc"], 0.5);
        assert_eq!(super::ipc(0, 1), None);
        assert_eq!(super::ipc(10, 0), Some(0.0));
        assert_eq!(value["threads"][0]["name"], "Render,Thread");
        assert_eq!(value["threads"][0]["tid"], 1655);
        assert_eq!(value["threads"][0]["rank"], 1);
        assert_eq!(value["threads"][1]["name"], "Render,worker");
        assert_eq!(value["threads"][1]["rank"], 2);
    }

    #[test]
    fn accepts_explicit_idle_output_with_no_counter_rows() {
        let value = parse(
            "Performance counter statistics,\nTotal test time,2.001146,seconds\n",
            1631,
        )
        .unwrap();
        assert_eq!(value["idle"], true);
        assert_eq!(value["threads"].as_array().unwrap().len(), 0);
        assert_eq!(value["totals"]["cpu_cycles"], 0);
        assert_eq!(value["totals"]["ipc"], Value::Null);
    }

    #[test]
    fn rejects_warnings_wrong_pids_incomplete_rows_and_bad_numbers() {
        let cases = [
            "WARNING: event unsupported\nPerformance counter statistics,\nTotal test time,1,seconds\n",
            "Performance counter statistics,\nT,99,7,1,cpu-cycles,1,GHz\nTotal test time,1,seconds\n",
            "Performance counter statistics,\nT,1631,7,1,cpu-cycles,1,GHz\nTotal test time,1,seconds\n",
            "Performance counter statistics,\nT,1631,7,nope,cpu-cycles,1,GHz\nTotal test time,1,seconds\n",
            "Performance counter statistics,\nT,1631,7,18446744073709551616,cpu-cycles,1,GHz\nTotal test time,1,seconds\n",
            "Performance counter statistics,\nT,1631,7,1,cpu-cycles,NaN,GHz\nTotal test time,1,seconds\n",
        ];
        for input in cases {
            assert!(
                parse(input, 1631).is_err(),
                "accepted invalid input: {input}"
            );
        }
    }

    #[test]
    fn rejects_duplicate_events_and_overflowing_totals() {
        let duplicate = "Performance counter statistics,\nT,1631,7,1,cpu-cycles,1,GHz\nT,1631,7,2,cpu-cycles,1,GHz\nTotal test time,1,seconds\n";
        assert!(parse(duplicate, 1631).is_err());

        let overflow = format!(
            "Performance counter statistics,\nA,1631,7,{},cpu-cycles,1,GHz\nB,1631,8,{},cpu-cycles,1,GHz\nTotal test time,1,seconds\n",
            u64::MAX,
            1
        );
        assert!(parse(&overflow, 1631).is_err());
    }
}
