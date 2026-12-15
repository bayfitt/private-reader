//! Reader-only Android verification. Only the isolated lab can invoke adb.
#![forbid(unsafe_code)]
mod counters;
mod device;
mod diff;
mod iterate;
mod metrics;
mod profile;
mod run;
mod scenario;
mod ui;

use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{env, path::Path, process::ExitCode};

const USAGE: &str = "reader-lab start phone|compact|wifi [--network-only] | status | egress [--exchange] | template SIGNED_EMULATOR_APK | iterate NEW.apk | run --apk FILE --scenario SCRIPT [--out NEW_DIR] | bench|profile --scenario SCRIPT [--out NEW_DIR] | diff BASELINE CURRENT | stop";
const PACKAGE: &str = "com.bayfitt.reader.gpu";

fn command(args: &[String]) -> Result<Value> {
    let (cmd, rest) = args.split_first().context(USAGE)?;
    match (cmd.as_str(), rest) {
        ("-h" | "--help" | "help", []) => return Ok(json!({"ok":true,"usage":USAGE})),
        ("diff", [base, current]) => return diff::compare(Path::new(base), Path::new(current)),
        ("__serve", [profile]) => return device::serve(device::Profile::parse(profile)?, false),
        ("__serve", [name, opt]) if name == "wifi" && opt == "--network-only" => {
            return device::serve(device::Profile::Wifi, true)
        }
        _ => {}
    }
    if let Some(s) = env::var_os("ANDROID_SERIAL") {
        ensure!(s == device::SERIAL, "refusing non-lab ANDROID_SERIAL");
    }
    let lab = device::Lab::open()?;
    let _lock = lab.lock("command")?;
    match (cmd.as_str(), rest) {
        ("start", [name]) => lab.start(device::Profile::parse(name)?, false),
        ("start", [name, opt]) if name == "wifi" && opt == "--network-only" => {
            lab.start(device::Profile::Wifi, true)
        }
        ("template", [base]) => iterate::prepare(Path::new(base)),
        ("iterate", [output]) => iterate::update(Path::new(output)),
        ("stop", []) => lab.stop(),
        ("egress", []) => lab.active()?.context("start wifi first")?.egress(false),
        ("egress", [opt]) if opt == "--exchange" => {
            lab.active()?.context("start wifi first")?.egress(true)
        }
        ("status", []) => match lab.active()? {
            Some(device) if device.network_only() => Ok(device.network_status()),
            Some(device) => {
                let mut status = device.status()?;
                status["reader"] = run::status(&device)?;
                Ok(status)
            }
            None => Ok(json!({"ok":true, "running":false})),
        },
        ("run" | "bench" | "profile", _) => {
            let input = run::Input::parse(rest, cmd == "run")?;
            let device = lab.active()?.context("start the lab first")?;
            run::execute(&device, input, cmd == "profile")
        }
        _ => bail!(USAGE),
    }
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let (report, code) = match command(&args) {
        Ok(report) => {
            let success = report
                .get("pass")
                .or_else(|| report.get("ok"))
                .and_then(Value::as_bool)
                == Some(true);
            (report, if success { 0 } else { 1 })
        }
        Err(e) => (json!({"ok":false, "error":format!("{e:#}")}), 2),
    };
    println!("{report}");
    ExitCode::from(code)
}
