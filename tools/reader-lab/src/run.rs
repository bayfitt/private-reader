use crate::{
    device::{private_dir, Device},
    metrics,
    scenario::{capture, Scenario},
    PACKAGE,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    env,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub struct Input {
    apk: Option<PathBuf>,
    script: Scenario,
    scenario_hash: String,
    out: Option<PathBuf>,
}

impl Input {
    pub fn parse(args: &[String], install: bool) -> Result<Self> {
        let (mut apk, mut scenario, mut out) = (None, None, None);
        let (pairs, remainder) = args.as_chunks::<2>();
        ensure!(remainder.is_empty(), "every option requires one value");
        for pair in pairs {
            let slot = match pair[0].as_str() {
                "--apk" if install => &mut apk,
                "--scenario" => &mut scenario,
                "--out" => &mut out,
                _ => bail!("unexpected option"),
            };
            ensure!(
                slot.replace(PathBuf::from(&pair[1])).is_none(),
                "duplicate option"
            );
        }
        ensure!(install == apk.is_some(), "run requires --apk");
        let file = scenario.context("--scenario is required")?;
        let info = file.metadata()?;
        ensure!(
            info.is_file() && info.len() <= 131072,
            "invalid scenario file"
        );
        let source = fs::read(file)?;
        let script: Scenario = serde_json::from_slice(&source)?;
        let scenario_hash = format!("{:x}", Sha256::digest(&source));
        script.validate()?;
        ensure!(!(install && script.resume), "resume requires bench");
        Ok(Self {
            apk,
            script,
            scenario_hash,
            out,
        })
    }
}

fn prepare_dir(input: &Input) -> Result<PathBuf> {
    let out = input.out.clone().unwrap_or_else(|| {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Path::new("runs").join(format!("{}-{id}", input.script.name))
    });
    if let Some(parent) = out.parent() {
        private_dir(parent)?;
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&out)
        .context("--out must name a new directory")?;
    Ok(out.canonicalize()?)
}

fn install(device: &Device<'_>, file: &Path) -> Result<String> {
    let file = file.canonicalize()?;
    ensure!(
        file.is_file() && file.extension().is_some_and(|ext| ext == "apk"),
        "expected a Reader APK"
    );
    let sdk = env::var_os("GPU_READER_SDK")
        .map(PathBuf::from)
        .context("GPU_READER_SDK is required")?;
    let aapt = sdk.join("build-tools/36.0.0/aapt");
    let manifest = Command::new(aapt)
        .args(["dump", "badging"])
        .arg(&file)
        .output()
        .context("Reader SDK aapt")?;
    let manifest_name = format!("package: name='{PACKAGE}' ");
    ensure!(
        manifest.status.success()
            && String::from_utf8_lossy(&manifest.stdout)
                .lines()
                .any(|l| l.starts_with(&manifest_name)),
        "APK does not declare the Reader package"
    );
    let mut hash = Sha256::new();
    std::io::copy(&mut File::open(&file)?, &mut hash)?;
    let response = device.text(&[
        "install",
        "--no-incremental",
        "-r",
        file.to_str().context("non-UTF8 APK path")?,
    ])?;
    ensure!(
        response.lines().any(|l| l.trim() == "Success"),
        "Reader installation failed"
    );
    Ok(format!("{:x}", hash.finalize()))
}

fn pid(device: &Device<'_>) -> Result<u32> {
    Ok(device.shell(&format!("pidof {PACKAGE}"))?.parse()?)
}
fn memory(device: &Device<'_>, id: u32) -> Result<Value> {
    metrics::memory(&device.shell(&format!("dumpsys meminfo {id}"))?)
}
fn ticks(device: &Device<'_>, id: u32) -> Result<(u64, u64)> {
    metrics::cpu(&device.shell(&format!("cat /proc/{id}/stat"))?)
}
fn frames(device: &Device<'_>) -> Result<Value> {
    metrics::frames(&device.shell(&format!("dumpsys gfxinfo {PACKAGE} framestats"))?)
}

pub fn status(device: &Device<'_>) -> Result<Value> {
    let list = device.shell(&format!("pidof {PACKAGE} || true"))?;
    if list.is_empty() {
        return Ok(json!({"running":false}));
    }
    let id = list.parse()?;
    let (utime, stime) = ticks(device, id)?;
    Ok(json!({"running":true,"pid":id,"memory":memory(device,id)?,
        "user_ticks":utime,"system_ticks":stime,"frames":frames(device)?}))
}

fn requested_surface_name(line: &str) -> Option<String> {
    let line = line.trim();
    let entry = if let Some(entry) = line.strip_prefix("RequestedLayerState{") {
        entry.strip_suffix('}')?
    } else {
        line
    };
    let name = entry
        .split_once(" parentId=")
        .map_or(entry, |(name, _)| name)
        .trim();
    if name.is_empty()
        || name.chars().any(char::is_control)
        || !name.contains("SurfaceView")
        || !name.contains(PACKAGE)
        || !name.contains("BLAST")
    {
        return None;
    }
    Some(name.to_owned())
}

fn surface_layer(list: &str) -> Option<String> {
    list.lines()
        .enumerate()
        .filter_map(|(order, line)| {
            let name = requested_surface_name(line)?;
            let background = name.to_ascii_lowercase().contains("background");
            let main_activity = name.contains("MainActivity");
            let sequence = name
                .rsplit_once('#')
                .and_then(|(_, suffix)| {
                    suffix
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect::<String>()
                        .parse::<u64>()
                        .ok()
                })
                .unwrap_or_default();
            Some((background, main_activity, sequence, order, name))
        })
        .max_by_key(|(background, main_activity, sequence, order, _)| {
            (!*background, *main_activity, *sequence, *order)
        })
        .map(|(_, _, _, _, name)| name)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

// SurfaceView posts buffers outside HWUI. Count presentation timestamps separately.
// Android can disable layer stats. An empty/unsupported result must not masquerade as 0 fps.
fn surface(device: &Device<'_>) -> Option<(String, Vec<u64>)> {
    let list = device.shell("dumpsys SurfaceFlinger --list").ok()?;
    let layer = surface_layer(&list)?;
    let raw = device
        .shell(&format!(
            "dumpsys SurfaceFlinger --latency {}",
            shell_quote(&layer)
        ))
        .ok()?;
    let times = raw
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        .filter(|t| *t != 0 && *t < i64::MAX as u64)
        .collect::<Vec<_>>();
    if times.is_empty() {
        return None;
    }
    Some((layer, times))
}

fn surface_delta(before: Option<(String, Vec<u64>)>, after: Option<(String, Vec<u64>)>) -> Value {
    let Some((layer, ts)) = after else {
        return json!({"available":false});
    };
    let last = before
        .filter(|(prev, _)| *prev == layer)
        .and_then(|(_, v)| v.last().copied());
    let fresh = ts.iter().filter(|&&t| t > last.unwrap_or(0)).count();
    json!({"available":true,"new_presentations":fresh,"matched_layer":last.is_some(),
        "window_may_be_truncated":ts.len()>=127 && fresh==ts.len()})
}

fn launch(device: &Device<'_>, report: &mut Value) -> Result<u32> {
    let response=device.shell(&format!("am start -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER -n {PACKAGE}/.MainActivity"))?;
    ensure!(
        response.lines().any(|s| s.trim() == "Status: ok"),
        "activity did not start"
    );
    report["launch_ms"] = json!(response.lines().find_map(|l| l
        .strip_prefix("TotalTime:")?
        .trim()
        .parse::<u64>()
        .ok()));
    pid(device).context("Reader exited during launch")
}

fn interaction(
    d: &Device<'_>,
    script: &Scenario,
    dir: &Path,
    id: u32,
    report: &mut Value,
    profile: bool,
) -> Result<()> {
    let hz = report["device"]["ticks_per_sec"]
        .as_u64()
        .filter(|v| *v != 0)
        .context("bad guest clock")?;
    report["memory_before"] = memory(d, id)?;
    let before = surface(d);
    d.shell(&format!("dumpsys gfxinfo {PACKAGE} reset"))?;
    let counter = profile
        .then(|| crate::profile::Capture::start(d, id))
        .transpose()?;
    let (u0, s0) = ticks(d, id).context("initial CPU sample")?;
    let t = Instant::now();
    let mut shots = Vec::new();
    let actions = (|| -> Result<()> {
        for (i, step) in script.steps.iter().enumerate() {
            step.execute(d, dir, &mut shots)
                .with_context(|| format!("step {}", i + 1))?;
            report["steps_completed"] = json!(i + 1);
        }
        Ok(())
    })();
    let sample = (|| -> Result<()> {
        let (u, s) = ticks(d, id).context("final CPU sample")?;
        let wall = t.elapsed().as_secs_f64();
        ensure!(
            pid(d)? == id && u >= u0 && s >= s0,
            "Reader process changed during measurement"
        );
        let cpu_seconds = ((u - u0) + (s - s0)) as f64 / hz as f64;
        report["cpu"] = json!({"user_ticks":u-u0, "system_ticks":s-s0,"ticks_per_sec":hz,
            "seconds":cpu_seconds,"wall_seconds":wall,"mean_cores":cpu_seconds/wall});
        if let Some(counter) = counter {
            report["simpleperf"] = counter.finish(dir)?;
        }
        report["frames"] = frames(d)?;
        report["memory"] = memory(d, id)?;
        report["native_surface"] = surface_delta(before, surface(d));
        capture(d, dir, "after", &mut shots)?;
        Ok(())
    })();
    report["screenshots"] = json!(shots);
    actions.and(sample)
}

fn crash_log(d: &Device<'_>, id: u32) -> Result<Value> {
    let logs = d.bytes(&[
        "logcat",
        "-b",
        "main",
        "-b",
        "system",
        "-b",
        "crash",
        "-v",
        "threadtime",
        "-d",
        "-s",
        "RustStdoutStderr:*",
        "rust:*",
        "DEBUG:*",
        "AndroidRuntime:E",
        "libc:F",
        "ActivityManager:E",
    ])?;
    Ok(metrics::crashes(
        &String::from_utf8_lossy(&logs),
        PACKAGE,
        id,
    ))
}

pub fn execute(d: &Device<'_>, input: Input, profile: bool) -> Result<Value> {
    let dir = prepare_dir(&input)?;
    let file = dir.join("metrics.json");
    let script = &input.script;
    let mut report = json!({"schema":1,"ok":false,"package":PACKAGE,"profile":d.profile(),
        "scenario":script.name,"scenario_hash":input.scenario_hash,"limits":script.limits,
        "steps_completed":0,"metrics":file,"screenshots":[]});
    let result = (|| -> Result<()> {
        report["device"] = d.status()?;
        d.wake()?;
        if let Some(apk) = &input.apk {
            report["apk_sha256"] = json!(install(d, apk)?);
        }
        if !script.resume {
            d.shell(&format!("am force-stop {PACKAGE}"))?;
        }
        d.text(&["logcat", "-b", "main", "-b", "system", "-b", "crash", "-c"])?;
        let measure = (|| -> Result<()> {
            let id = if script.resume {
                pid(d).context("resume requires a running Reader")?
            } else {
                launch(d, &mut report)?
            };
            report["pid"] = json!(id);
            interaction(d, script, &dir, id, &mut report, profile)
        })();
        let logs = crash_log(d, report["pid"].as_u64().unwrap_or_default() as u32);
        if let Ok(value) = &logs {
            report["crashes"] = value.clone();
        }
        measure?;
        logs?;
        ensure!(
            report["crashes"]["detected"] == false,
            "Reader crash marker detected"
        );
        Ok(())
    })();
    if let Err(e) = result {
        report["error"] = json!(format!("{e:#}"));
    } else {
        report["ok"] = json!(true);
    }
    let temp = dir.join("metrics.tmp");
    fs::write(&temp, serde_json::to_vec_pretty(&report)?)?;
    fs::rename(temp, file)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_layer_names_preserve_android_15_and_16_formats() {
        let android_15 = "RequestedLayerState{SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#107 parentId=106}";
        let android_16 = "RequestedLayerState{ec61334 SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#113 parentId=112}";

        assert_eq!(
            surface_layer(android_15),
            Some("SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#107".into())
        );
        assert_eq!(
            surface_layer(android_16),
            Some("ec61334 SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#113".into())
        );
    }

    #[test]
    fn surface_layer_prefers_new_foreground_surface_and_quotes_shell_input() {
        let list = concat!(
            "RequestedLayerState{SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#107 parentId=106}\n",
            "RequestedLayerState{SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#110 parentId=109}\n",
            "RequestedLayerState{SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#118 Background parentId=117}\n",
        );

        assert_eq!(
            surface_layer(list),
            Some("SurfaceView[com.bayfitt.reader.gpu/com.bayfitt.reader.gpu.MainActivity](BLAST)#110".into())
        );
        assert_eq!(shell_quote("layer'name"), "'layer'\\''name'");
    }

    #[test]
    fn surface_timestamps_are_not_hwui_frames() {
        let prev = Some(("page".into(), vec![1, 2]));
        let next = Some(("page".into(), vec![1, 2, 4, 6]));
        assert_eq!(surface_delta(prev, next)["new_presentations"], 2);
        assert_eq!(surface_delta(None, None)["available"], false);
    }
    #[test]
    fn rejects_target_overrides_and_duplicate_options() {
        for args in [["--serial", "other"], ["--apk", "x"], ["--", "shell"]] {
            assert!(Input::parse(&args.map(String::from), false).is_err())
        }
        assert!(Input::parse(&["--apk", "f", "--apk", "g"].map(String::from), true).is_err());
    }
}
