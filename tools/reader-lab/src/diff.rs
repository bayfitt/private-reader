use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Component, Path, PathBuf};

const MAX_METRICS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PNG_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PNG_DECODE_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub p95_slack_ms: f64,
    pub max_pss_kib: u64,
    pub max_changed_ratio: f64,
    pub pixel_tolerance: u8,
    pub ignore_top: f64,
    pub ignore_bottom: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            p95_slack_ms: 0.0,
            max_pss_kib: 1_048_576,
            max_changed_ratio: 0.01,
            pixel_tolerance: 8,
            ignore_top: 0.04,
            ignore_bottom: 0.03,
        }
    }
}

impl Limits {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.p95_slack_ms.is_finite() && self.p95_slack_ms >= 0.0,
            "p95_slack_ms must be finite and nonnegative"
        );
        ensure!(
            self.max_changed_ratio.is_finite() && (0.0..=1.0).contains(&self.max_changed_ratio),
            "max_changed_ratio must be finite and between 0 and 1"
        );
        ensure!(
            self.ignore_top.is_finite()
                && self.ignore_bottom.is_finite()
                && self.ignore_top >= 0.0
                && self.ignore_bottom >= 0.0
                && self.ignore_top + self.ignore_bottom < 1.0,
            "ignore_top and ignore_bottom must be finite, nonnegative, and sum to less than 1"
        );
        Ok(())
    }
}

#[derive(Deserialize)]
struct Report {
    schema: u32,
    ok: bool,
    profile: String,
    scenario: String,
    scenario_hash: Option<String>,
    frames: Option<Frames>,
    memory: Memory,
    memory_before: Option<Memory>,
    crashes: Crashes,
    screenshots: Vec<Screenshot>,
    #[serde(default)]
    limits: Limits,
}
#[derive(Deserialize)]
struct Frames {
    p95_ms: Option<f64>,
    total: Option<u64>,
    source: Option<String>,
}
#[derive(Deserialize)]
struct Memory {
    total_pss_kib: u64,
    native_heap_kib: u64,
}
#[derive(Deserialize)]
struct Crashes {
    detected: bool,
}
#[derive(Deserialize)]
struct Screenshot {
    name: String,
    file: String,
}

fn read_report(path: &Path) -> Result<Report> {
    let meta = fs::metadata(path)?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_METRICS_BYTES,
        "expected a bounded metrics file"
    );
    let report: Report = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        report.schema == 1
            && !report.profile.trim().is_empty()
            && !report.scenario.trim().is_empty(),
        "invalid schema, profile or scenario"
    );
    ensure!(
        (1..=17).contains(&report.screenshots.len()),
        "missing or excessive screenshots"
    );
    let mut names = HashSet::new();
    for shot in &report.screenshots {
        ensure!(
            !shot.name.trim().is_empty() && names.insert(&shot.name),
            "invalid or duplicate screenshot name"
        );
    }
    Ok(report)
}

impl Report {
    fn p95(&self) -> Result<Option<f64>> {
        let frames = self.frames.as_ref().context("missing frame data")?;
        if frames.total == Some(0)
            && frames.source.as_deref() == Some("idle")
            && frames.p95_ms.is_none()
        {
            return Ok(None);
        }
        Ok(Some(
            frames
                .p95_ms
                .filter(|v| v.is_finite() && *v > 0.)
                .context("missing or invalid p95_ms")?,
        ))
    }
    fn max_sampled_pss(&self) -> u64 {
        self.memory
            .total_pss_kib
            .max(self.memory_before.as_ref().map_or(0, |m| m.total_pss_kib))
    }
}

/// Baseline policy always wins. A report cannot authorize its own regression.
pub fn compare(baseline: &Path, current: &Path) -> Result<Value> {
    let mut failures = Vec::new();
    let mut images = Vec::new();
    let mut summary = json!({});
    let check = (|| -> Result<()> {
        let a = read_report(baseline).context("baseline metrics")?;
        let b = read_report(current).context("current metrics")?;
        ensure!(
            a.profile == b.profile
                && a.scenario == b.scenario
                && a.scenario_hash == b.scenario_hash,
            "no matching profile/scenario"
        );
        let limits = &a.limits;
        limits.validate()?;
        for (label, report) in [("baseline", &a), ("current", &b)] {
            if !report.ok {
                failures.push(format!("{label} run failed"));
            }
            if report.crashes.detected {
                failures.push(format!("{label} crash detected"));
            }
            let pss = report.max_sampled_pss();
            if pss == 0 || pss > limits.max_pss_kib {
                failures.push(format!(
                    "{label} PSS {pss} KiB outside 1..={} KiB",
                    limits.max_pss_kib
                ));
            }
            summary[label] = json!({"profile":report.profile,"scenario":report.scenario,
                "max_sampled_pss_kib":pss,"native_heap_kib":report.memory.native_heap_kib,
                "p95_ms":report.frames.as_ref().and_then(|f|f.p95_ms)});
        }
        match (a.p95(), b.p95()) {
            (Ok(Some(prev)), Ok(Some(now))) if now > prev + limits.p95_slack_ms => {
                failures.push(format!(
                    "p95_ms {prev:.3} -> {now:.3} exceeds {:.3} ms slack",
                    limits.p95_slack_ms
                ))
            }
            (Ok(Some(_)), Ok(Some(_))) | (Ok(None), Ok(None)) => (),
            _ => failures.push("missing or incomparable frame samples".into()),
        }
        ensure!(
            a.screenshots.len() == b.screenshots.len(),
            "different screenshot counts"
        );
        for left in &a.screenshots {
            let right = b
                .screenshots
                .iter()
                .find(|s| s.name == left.name)
                .context("missing matching screenshot")?;
            let original = read_png(&screenshot_path(baseline, &left.file)?)?;
            let actual = read_png(&screenshot_path(current, &right.file)?)?;
            let (changed, total, ratio) = compare_images(&original, &actual, limits)?;
            let pass = ratio <= limits.max_changed_ratio;
            if !pass {
                failures.push(format!(
                    "{} changed ratio {ratio:.5} exceeds {:.5}",
                    left.name, limits.max_changed_ratio
                ));
            }
            images.push(
                json!({"name":left.name,"changed_pixels":changed,"compared_pixels":total,
                "changed_ratio":ratio,"pass":pass}),
            );
        }
        Ok(())
    })();
    if let Err(error) = check {
        failures.push(format!("{error:#}"));
    }
    summary["pass"] = json!(failures.is_empty());
    summary["failures"] = json!(failures);
    summary["screenshots"] = json!(images);
    Ok(summary)
}

struct RgbImage {
    width: u32,
    height: u32,
    channels: usize,
    pixels: Vec<u8>,
}

fn screenshot_path(metrics: &Path, file: &str) -> Result<PathBuf> {
    ensure!(
        !file.contains(['/', '\\'])
            && file.ends_with(".png")
            && matches!(
                Path::new(file).components().next(),
                Some(Component::Normal(_))
            ),
        "expected PNG basename"
    );
    Ok(metrics.with_file_name(file))
}

fn read_png(path: &Path) -> Result<RgbImage> {
    let metadata = fs::symlink_metadata(path).context("cannot stat screenshot")?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_PNG_FILE_BYTES,
        "invalid screenshot file"
    );
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    decoder.set_limits(png::Limits {
        bytes: MAX_PNG_DECODE_BYTES,
    });
    let mut reader = decoder.read_info()?;
    let (width, height) = reader.info().size();
    ensure!(
        u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS,
        "too many pixels"
    );
    let n = reader
        .output_buffer_size()
        .filter(|n| *n <= MAX_PNG_DECODE_BYTES)
        .context("invalid PNG size")?;
    let mut pixels = vec![0; n];
    let output = reader.next_frame(&mut pixels)?;
    ensure!(
        output.bit_depth == png::BitDepth::Eight
            && output.width == width
            && output.height == height,
        "expected a full 8-bit frame"
    );
    let channels = match output.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => anyhow::bail!("expected RGB or RGBA"),
    };
    ensure!(
        output.buffer_size() == n && n == width as usize * height as usize * channels,
        "invalid PNG row length"
    );
    Ok(RgbImage {
        width,
        height,
        channels,
        pixels,
    })
}

fn compare_images(a: &RgbImage, b: &RgbImage, limits: &Limits) -> Result<(usize, usize, f64)> {
    ensure!(
        a.width == b.width && a.height == b.height,
        "screenshot dimensions differ"
    );
    let top = (limits.ignore_top * a.height as f64).ceil() as usize;
    let bottom = (limits.ignore_bottom * a.height as f64).ceil() as usize;
    let (width, height) = (a.width as usize, a.height as usize);
    ensure!(top + bottom < height && width != 0, "no visible pixels");
    let count = (height - top - bottom) * width;
    let changed = a
        .pixels
        .chunks_exact(a.channels)
        .zip(b.pixels.chunks_exact(b.channels))
        .skip(top * width)
        .take(count)
        .filter(|(x, y)| (0..3).any(|ch| x[ch].abs_diff(y[ch]) > limits.pixel_tolerance))
        .count();
    Ok((changed, count, changed as f64 / count as f64))
}
#[cfg(test)]
mod tests {
    use super::*;
    use png::{BitDepth, ColorType, Encoder};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("reader-lab-diff-{}-{id}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_png(path: &Path, width: u32, height: u32, color: png::ColorType, bytes: &[u8]) {
        let file = File::create(path).unwrap();
        let mut encoder = Encoder::new(file, width, height);
        encoder.set_color(color);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(bytes).unwrap();
    }

    fn write_metrics(path: &Path, p95_ms: f64, file: &str, limits: Value) {
        let metrics = json!({
            "schema": 1,
            "ok": true,
            "profile": "phone",
            "scenario": "reader",
            "frames": {"p95_ms": p95_ms},
            "memory": {"total_pss_kib": 1000, "native_heap_kib": 400},
            "crashes": {"detected": false},
            "screenshots": [{"name": "after", "file": file}],
            "limits": limits,
        });
        fs::write(path, serde_json::to_vec(&metrics).unwrap()).unwrap();
    }

    #[test]
    fn limits_default_partial_fields_and_validate() {
        let limits: Limits = serde_json::from_str(r#"{"pixel_tolerance":12}"#).unwrap();
        assert_eq!(limits.pixel_tolerance, 12);
        assert_eq!(limits.p95_slack_ms, 0.0);
        assert_eq!(limits.max_changed_ratio, 0.01);
        assert!(limits.validate().is_ok());
        assert!(serde_json::from_str::<Limits>(r#"{"unknown":1}"#).is_err());

        let invalid = Limits {
            ignore_top: 0.8,
            ignore_bottom: 0.2,
            ..Limits::default()
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn compares_rgb_and_rgba_while_ignoring_bars_and_tolerating_small_changes() {
        let baseline_dir = TestDir::new();
        let current_dir = TestDir::new();
        let width = 10u32;
        let height = 10u32;
        let mut baseline_rgb = vec![0; (width * height * 3) as usize];
        let mut current_rgba = vec![0; (width * height * 4) as usize];
        for pixel in 0..(width * height) as usize {
            current_rgba[pixel * 4 + 3] = 255;
        }
        // A large status-bar change is ignored.
        current_rgba[0] = 255;
        // A change equal to the tolerance is not counted.
        current_rgba[(5 * width as usize) * 4] = 8;
        // One above the tolerance is counted, but remains within the ratio cap.
        current_rgba[(6 * width as usize) * 4] = 9;
        baseline_rgb.fill(0);

        write_png(
            &baseline_dir.0.join("after.png"),
            width,
            height,
            ColorType::Rgb,
            &baseline_rgb,
        );
        write_png(
            &current_dir.0.join("after.png"),
            width,
            height,
            ColorType::Rgba,
            &current_rgba,
        );
        let limits = json!({
            "max_pss_kib": 2000,
            "max_changed_ratio": 0.02,
            "pixel_tolerance": 8,
            "ignore_top": 0.1,
            "ignore_bottom": 0.1,
        });
        let baseline_json = baseline_dir.0.join("metrics.json");
        let current_json = current_dir.0.join("metrics.json");
        write_metrics(&baseline_json, 100.0, "after.png", limits);
        write_metrics(&current_json, 100.0, "after.png", json!({}));

        let result = compare(&baseline_json, &current_json).unwrap();
        assert_eq!(result["pass"], true);
        assert_eq!(result["screenshots"][0]["changed_pixels"], 1);
    }

    #[test]
    fn rejects_path_traversal_and_nonmatching_scenarios() {
        let baseline_dir = TestDir::new();
        let current_dir = TestDir::new();
        let baseline_json = baseline_dir.0.join("metrics.json");
        let current_json = current_dir.0.join("metrics.json");
        write_metrics(&baseline_json, 100.0, "../after.png", json!({}));
        write_metrics(&current_json, 100.0, "after.png", json!({}));
        let result = compare(&baseline_json, &current_json).unwrap();
        assert_eq!(result["pass"], false);
        assert!(result["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|failure| failure.as_str().unwrap().contains("basename")));

        let mismatched = json!({
            "schema": 1,
            "ok": true,
            "profile": "tablet",
            "scenario": "reader",
            "frames": {"p95_ms": 100},
            "memory": {"total_pss_kib": 1000, "native_heap_kib": 400},
            "crashes": {"detected": false},
            "screenshots": [{"name": "after", "file": "after.png"}],
        });
        fs::write(&current_json, serde_json::to_vec(&mismatched).unwrap()).unwrap();
        let result = compare(&baseline_json, &current_json).unwrap();
        assert_eq!(result["pass"], false);
        assert!(result["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|failure| failure
                .as_str()
                .unwrap()
                .contains("no matching profile/scenario")));
    }
}
