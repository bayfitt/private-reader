//! Secret-free counters for the app log. Do not serialize the reader's live
//! status object here: it contains references, selections and footnote text.
use std::collections::VecDeque;
use std::fmt::Write;
use std::time::Instant;

#[derive(Default)]
struct Latency {
    samples: u64,
    last: f64,
    max: f64,
    sum: f64,
}

impl Latency {
    fn push(&mut self, ms: f64) {
        self.samples += 1;
        self.last = ms;
        self.max = self.max.max(ms);
        self.sum += ms;
    }

    fn report(&self, out: &mut String, label: &str) {
        if self.samples > 0 {
            let _ = writeln!(
                out,
                "  {label} ms · last={:.2} mean={:.2} max={:.2} n={}",
                self.last,
                self.sum / self.samples as f64,
                self.max,
                self.samples
            );
        }
    }
}

pub(crate) struct Frame {
    pub width: i32,
    pub height: i32,
    pub plan_ms: f64,
    pub draw_ms: f64,
    pub swap_ms: f64,
    pub gpu_ns: Option<u64>,
    pub vertices: usize,
    pub entries: usize,
    pub uploaded: u64,
    pub resets: u64,
}

#[derive(Default)]
pub(crate) struct Telemetry {
    phase: &'static str,
    phase_since: Option<Instant>,
    start: Option<Instant>,
    busy_since: Option<Instant>,
    last_frame: Option<Instant>,
    events: VecDeque<(u64, &'static str, u64)>,
    contexts: u64,
    attached: bool,
    driver: String,
    timer: bool,
    commands: u64,
    coalesced: u64,
    max_batch: usize,
    batches: u64,
    errors: u64,
    slow: u64,
    reason: &'static str,
    width: i32,
    height: i32,
    vertices: usize,
    entries: usize,
    uploaded: u64,
    resets: u64,
    mesh_reuses: u64,
    mesh_uploads: u64,
    type_commits: u64,
    fonts: Latency,
    request: Latency,
    parse: Latency,
    layout: Latency,
    draw: Latency,
    swap: Latency,
    gpu: Latency,
    frame: Latency,
}

// Only the two GL strings supplied by the driver pass this boundary.
fn driver(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || " .()_-+".contains(*c))
        .take(84)
        .collect()
}

impl Telemetry {
    fn event(&mut self, label: &'static str) {
        let ms = self
            .start
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_millis() as u64;
        if let Some((time, last, count)) = self.events.back_mut() {
            if *last == label {
                *time = ms;
                *count += 1;
                return;
            }
        }
        if self.events.len() == 12 {
            self.events.pop_front();
        }
        self.events.push_back((ms, label, 1));
    }

    pub fn phase(&mut self, label: &'static str) {
        if self.phase != label {
            self.phase = label;
            self.phase_since = Some(Instant::now());
            self.event(label);
        }
    }

    pub fn fonts(&mut self, ms: f64) {
        self.fonts.push(ms);
        self.phase("waiting for passage");
    }

    pub fn attach(&mut self, renderer: &str, version: &str, timer: bool) {
        self.contexts += 1;
        self.attached = true;
        self.driver = format!("{} · {}", driver(renderer), driver(version));
        self.timer = timer;
        self.gpu = Latency::default();
        self.uploaded = 0;
        self.resets = 0;
        self.event("surface attached");
    }

    pub fn detach(&mut self) {
        self.attached = false;
        self.event("surface detached");
    }

    pub fn loading(&mut self, request: f64, parse: f64) {
        self.request.push(request);
        self.parse.push(parse);
        self.phase("planning passage");
    }

    pub fn fail(&mut self, phase: &'static str) {
        self.errors += 1;
        self.phase(phase);
    }

    pub fn batch(&mut self, raw: usize, compact: usize, reason: &'static str) {
        self.commands += raw as u64;
        self.coalesced += raw.saturating_sub(compact) as u64;
        self.max_batch = self.max_batch.max(raw);
        self.batches += 1;
        self.reason = reason;
        self.busy_since = Some(Instant::now());
    }

    pub fn idle(&mut self) {
        self.busy_since = None;
    }

    pub fn mesh(&mut self, reused: bool, uploaded: bool) {
        self.mesh_reuses += u64::from(reused);
        self.mesh_uploads += u64::from(uploaded);
    }

    pub fn type_commit(&mut self) {
        self.type_commits += 1;
    }

    pub fn frame(&mut self, f: Frame) {
        self.width = f.width;
        self.height = f.height;
        self.vertices = f.vertices;
        self.entries = f.entries;
        self.uploaded = f.uploaded;
        self.resets = f.resets;
        self.layout.push(f.plan_ms);
        self.draw.push(f.draw_ms);
        self.swap.push(f.swap_ms);
        if let Some(ns) = f.gpu_ns {
            self.gpu.push(ns as f64 / 1_000_000.);
        }
        let elapsed = self
            .busy_since
            .map_or(f.plan_ms + f.draw_ms + f.swap_ms, |t| {
                t.elapsed().as_secs_f64() * 1000.
            });
        self.frame.push(elapsed);
        if elapsed > 33.33 {
            self.slow += 1;
        }
        self.last_frame = Some(Instant::now());
        self.event(self.reason);
    }

    pub fn report(&self) -> String {
        let mut out = String::with_capacity(1400);
        let phase = if self.phase.is_empty() {
            "not started"
        } else {
            self.phase
        };
        let _ = writeln!(
            out,
            "GPU / native reader\n  State={phase} · attached={} · surfaces={} · errors={}",
            self.attached, self.contexts, self.errors
        );
        if let Some(t) = self.phase_since {
            let _ = writeln!(out, "  In state={} ms", t.elapsed().as_millis());
        }
        if let Some(t) = self.busy_since {
            let _ = writeln!(
                out,
                "  Worker processing {} for {} ms",
                self.reason,
                t.elapsed().as_millis()
            );
        }
        if !self.driver.is_empty() {
            let _ = writeln!(out, "  Driver={}", self.driver);
        }
        let _ = writeln!(
            out,
            "  Commands={} · batches={} · merged={} · largest batch={}",
            self.commands, self.batches, self.coalesced, self.max_batch
        );
        let _ = writeln!(
            out,
            "  Frames swapped={} · worker over 33 ms={}",
            self.frame.samples, self.slow
        );
        let _ = writeln!(
            out,
            "  Glyph mesh reuses={} · uploads={} · text size commits={}",
            self.mesh_reuses, self.mesh_uploads, self.type_commits
        );
        if let Some(t) = self.last_frame {
            let _ = writeln!(
                out,
                "  Last swap={} ms ago · {}x{} · vertices={}",
                t.elapsed().as_millis(),
                self.width,
                self.height,
                self.vertices
            );
            let _ = writeln!(
                out,
                "  Atlas glyphs={} · uploaded bytes={} · resets={} (latest surface)",
                self.entries, self.uploaded, self.resets
            );
        }
        for (metric, name) in [
            (&self.fonts, "Font setup"),
            (&self.request, "Passage request"),
            (&self.parse, "Parse"),
            (&self.layout, "Plan"),
            (&self.draw, "Draw submission"),
            (&self.swap, "EGL swap"),
            (&self.frame, "Worker through swap (wall)"),
            (&self.gpu, "GPU draw (sampled)"),
        ] {
            metric.report(&mut out, name);
        }
        if self.gpu.samples == 0 {
            out.push_str(if self.timer {
                "  GPU timer · no completed valid sample yet\n"
            } else {
                "  GPU timer unavailable\n"
            });
        }
        out.push_str("  Recent renderer events (ms since worker start)\n");
        for &(time, label, count) in &self.events {
            let _ = writeln!(out, "    +{time}ms {label} ×{count}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_is_bounded_and_gpu_time_requires_a_real_sample() {
        let mut t = Telemetry::default();
        t.phase("initializing fonts");
        t.fonts(2.0);
        t.attach("GPU\nfake injected line", "GLES 3.2", true);
        assert!(t.report().contains("no completed valid sample"));
        t.loading(50., 1.);
        t.batch(4, 2, "load");
        t.frame(Frame {
            width: 100,
            height: 200,
            plan_ms: 2.,
            draw_ms: 4.,
            swap_ms: 1.,
            gpu_ns: Some(325_000),
            vertices: 30,
            entries: 5,
            uploaded: 80,
            resets: 1,
        });
        t.idle();
        for _ in 0..200 {
            t.detach();
            t.fail("draw failed");
            t.phase("ready");
        }
        let out = t.report();
        assert!(out.contains("Frames swapped=1"));
        assert!(out.contains("GPU draw (sampled) ms · last=0.33"));
        assert!(out.contains("merged=2"));
        assert!(!out.contains("\nfake"));
        assert_eq!(t.events.len(), 12);
        assert!(out.len() < 2048);
        t.attach("Other", "GLES", false);
        assert!(t.report().contains("GPU timer unavailable"));
        assert!(!t.report().contains("GPU draw (sampled) ms"));
    }
}
