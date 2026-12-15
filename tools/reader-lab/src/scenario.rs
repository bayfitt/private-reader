use crate::{
    device::Device,
    diff::Limits,
    ui::{self, Selector},
    PACKAGE,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub resume: bool,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    ReaderMenu {},
    Pinch {
        outward: bool,
    },
    Tap {
        selector: Option<Selector>,
        x: Option<f64>,
        y: Option<f64>,
    },
    Swipe {
        from: [f64; 2],
        to: [f64; 2],
        ms: u64,
    },
    Wait {
        ms: u64,
    },
    WaitFor {
        selector: Selector,
        timeout_ms: u64,
    },
    Back {},
    Screenshot {
        name: String,
    },
}

fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn check_selector(s: &Selector) -> Result<()> {
    let fields = [
        s.text.as_deref(),
        s.description.as_deref(),
        s.resource_id.as_deref(),
    ];
    ensure!(
        fields.iter().any(Option::is_some)
            && fields
                .into_iter()
                .flatten()
                .all(|x| !x.is_empty() && x.len() <= 512),
        "empty or oversized selector"
    );
    Ok(())
}

impl Scenario {
    pub fn validate(&self) -> Result<()> {
        ensure!(label(&self.name), "invalid scenario name");
        self.limits.validate()?;
        ensure!(
            (1..=128).contains(&self.steps.len()),
            "scenario must contain 1 to 128 steps"
        );
        let mut names = HashSet::new();
        let mut total = 0;
        for step in &self.steps {
            match step {
                Step::Tap {
                    selector: Some(s),
                    x: None,
                    y: None,
                } => check_selector(s)?,
                Step::Tap {
                    selector: None,
                    x: Some(x),
                    y: Some(y),
                } => {
                    ui::point(*x, *y, 2, 2)?;
                }
                Step::Tap { .. } => {
                    anyhow::bail!("tap needs either one selector or one normalized x/y pair")
                }
                Step::Swipe { from, to, ms } => {
                    ensure!((1..=5000).contains(ms), "swipe duration out of range");
                    for [x, y] in [from, to] {
                        ui::point(*x, *y, 2, 2)?;
                    }
                    total += *ms;
                }
                Step::Wait { ms } => {
                    ensure!(*ms <= 60000, "wait is too long");
                    total += *ms;
                }
                Step::WaitFor {
                    selector,
                    timeout_ms,
                } => {
                    check_selector(selector)?;
                    ensure!((1..=60000).contains(timeout_ms), "timeout out of range");
                    total += *timeout_ms;
                }
                Step::Screenshot { name } => {
                    ensure!(
                        label(name) && name != "after" && names.insert(name) && names.len() <= 16,
                        "reserved, duplicate or invalid screenshot name"
                    );
                }
                Step::Pinch { .. } => total += 800,
                Step::Back {} | Step::ReaderMenu {} => {}
            }
        }
        ensure!(total <= 300_000, "scenario waits exceed five minutes");
        Ok(())
    }
}

fn reader_focused(dump: &str) -> bool {
    let Some(focus) = dump
        .lines()
        .find_map(|s| s.trim().strip_prefix("mCurrentFocus="))
    else {
        return false;
    };
    let owner = format!(" u0 {PACKAGE}/");
    if focus.contains(&owner) {
        return true;
    }
    // Android labels spinner windows by token. Require the exact window's
    // owner and parent. The focused activity alone can be behind a dialog.
    if !focus.starts_with("Window{") || !focus.contains(" u0 PopupWindow:") {
        return false;
    }
    let header = format!(" {focus}:");
    let package = format!("package={PACKAGE}");
    let mut matched = false;
    let mut owned = false;
    for line in dump.lines().map(str::trim) {
        if line.starts_with("Window #") {
            matched = line.ends_with(&header);
            owned = false;
        } else if matched && line.starts_with("mOwnerUid=") {
            owned = line.split_whitespace().any(|token| token == package);
        } else if matched && owned && line.starts_with("mParentWindow=Window{") {
            return line.contains(&owner);
        }
    }
    false
}

fn focused(device: &Device<'_>) -> Result<()> {
    let dump = device.shell(
        "dumpsys window | grep -E 'mCurrentFocus=|^ *Window #|^ *mOwnerUid=|^ *mParentWindow='",
    )?;
    ensure!(reader_focused(&dump), "Reader is not the foreground window");
    Ok(())
}

fn find(device: &Device<'_>, s: &Selector) -> Result<(u32, u32)> {
    let (w, h) = device.profile().size();
    let xml = device.text(&["exec-out", "uiautomator", "dump", "/dev/tty"])?;
    ui::center(&xml, s, w, h)
}

pub fn capture(device: &Device<'_>, out: &Path, name: &str, shots: &mut Vec<Value>) -> Result<()> {
    focused(device)?;
    let image = device.bytes(&["exec-out", "screencap", "-p"])?;
    ensure!(
        image.len() >= 24
            && image.starts_with(b"\x89PNG\r\n\x1a\n")
            && image.ends_with(b"IEND\xaeB\x60\x82"),
        "missing or truncated PNG"
    );
    let (w, h) = device.profile().size();
    ensure!(
        image[16..20] == w.to_be_bytes() && image[20..24] == h.to_be_bytes(),
        "unexpected screen geometry"
    );
    let file = format!("{name}.png");
    fs::write(out.join(&file), image)?;
    shots.push(json!({"name":name,"file":file}));
    Ok(())
}

impl Step {
    pub fn execute(&self, device: &Device<'_>, out: &Path, shots: &mut Vec<Value>) -> Result<()> {
        let (w, h) = device.profile().size();
        match self {
            Self::Pinch { outward } => {
                focused(device)?;
                pinch(device, *outward)?;
            }
            Self::ReaderMenu {} => {
                focused(device)?;
                let (x, y) = (w / 2, h / 3);
                device.shell(&format!(
                    "input tap {x} {y} && input tap {x} {y} && input tap {x} {y}"
                ))?;
            }
            Self::Tap { selector, x, y } => {
                let (x, y) = if let Some(s) = selector {
                    find(device, s)?
                } else {
                    ui::point(x.context("missing x")?, y.context("missing y")?, w, h)?
                };
                focused(device)?;
                device.shell(&format!("input tap {x} {y}"))?;
            }
            Self::Swipe { from, to, ms } => {
                let (x, y) = ui::point(from[0], from[1], w, h)?;
                let (u, v) = ui::point(to[0], to[1], w, h)?;
                focused(device)?;
                device.shell(&format!("input swipe {x} {y} {u} {v} {ms}"))?;
            }
            Self::Back {} => {
                focused(device)?;
                device.shell("input keyevent KEYCODE_BACK")?;
            }
            Self::Wait { ms } => sleep(Duration::from_millis(*ms)),
            Self::WaitFor {
                selector,
                timeout_ms,
            } => {
                let deadline = Instant::now() + Duration::from_millis(*timeout_ms);
                loop {
                    match find(device, selector) {
                        Ok(_) => {
                            focused(device)?;
                            break;
                        }
                        Err(e) if Instant::now() >= deadline => {
                            return Err(e.context("wait_for timed out"))
                        }
                        Err(_) => sleep(Duration::from_millis(180)),
                    }
                }
            }
            Self::Screenshot { name } => capture(device, out, name, shots)?,
        }
        Ok(())
    }
}

// Input events are restricted to the x86-64 lab's virtual touchscreen. Use one
// stream per gesture so no per-frame adb or input process competes with Reader.
fn pinch(d: &Device<'_>, outward: bool) -> Result<()> {
    use std::{io::Write, process::Stdio};
    ensure!(
        d.shell("getprop ro.kernel.qemu")? == "1"
            && d.shell("getprop ro.product.cpu.abi")? == "x86_64",
        "wrong gesture target"
    );
    let path=d.shell(r#"su 0 sh -c 'for n in /sys/class/input/event*/device/name; do if [ "$(cat "$n")" = virtio_input_multi_touch_1 ]; then echo "$n";fi;done'"#)?;
    let number = path
        .strip_prefix("/sys/class/input/event")
        .and_then(|s| s.strip_suffix("/device/name"))
        .context("missing virtual multi-touch device")?
        .parse::<u8>()?;
    let device = format!("/dev/input/event{number}");
    let mut cmd = d.adb_command(10)?;
    let mut child = cmd
        .args(["shell", "-T", &format!("su 0 sh -c 'cat > {device}'")])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("missing pinch input")?;
    let write = (|| -> Result<()> {
        for step in 0..=26_i32 {
            let mut data = Vec::with_capacity(420);
            let mut event = |ty: u16, code: u16, v: i32| {
                data.extend_from_slice(&[0; 16]);
                data.extend_from_slice(&ty.to_le_bytes());
                data.extend_from_slice(&code.to_le_bytes());
                data.extend_from_slice(&v.to_le_bytes());
            };
            for slot in 0..=1 {
                event(3, 47, slot); // ABS_MT_SLOT
                if step == 26 {
                    event(3, 57, -1);
                    continue;
                }
                if step == 0 {
                    event(3, 57, 700 + slot);
                    event(3, 58, 512);
                    event(3, 48, 16);
                }
                let radius = 5600 + if outward { step } else { 25 - step } * 115;
                event(3, 53, 16384 + (2 * slot - 1) * radius);
                event(3, 54, 16384);
            }
            event(0, 0, 0); // SYN_REPORT
            input.write_all(&data)?;
            sleep(Duration::from_millis(24));
        }
        Ok(())
    })();
    drop(input);
    let result = child.wait()?;
    write?;
    ensure!(result.success(), "pinch injection failed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn popup_requires_its_own_reader_parent_and_owner() {
        let ok = format!("mCurrentFocus=Window{{d2 u0 PopupWindow:abc}}\n  Window #6 Window{{d2 u0 PopupWindow:abc}}:\n    mOwnerUid=10148 package={PACKAGE} appop=NONE\n    mParentWindow=Window{{c4 u0 {PACKAGE}/.MainActivity}}");
        assert!(reader_focused(&ok));
        assert!(reader_focused(&format!(
            "mCurrentFocus=Window{{c4 u0 {PACKAGE}/.MainActivity}}"
        )));
        assert!(!reader_focused(&ok.replacen("d2", "ff", 1)));
        assert!(!reader_focused(
            &ok.replace("package=com.", "package=other.")
        ));
        assert!(!reader_focused(&ok.replace("u0 com.", "u0 other.")));
        assert!(!reader_focused(&ok.replace(
            "mParentWindow=",
            "Window #7 Window{123}:\nmParentWindow="
        )));
        assert!(!reader_focused("mCurrentFocus=null"));
    }
    fn scenario(step: Value) -> bool {
        serde_json::from_value::<Scenario>(json!({"name":"test","steps":[step]}))
            .is_ok_and(|s| s.validate().is_ok())
    }
    #[test]
    fn rejects_ambiguous_input_and_paths() {
        for step in [
            json!({"action":"tap","selector":{"text":"ok"},"x":0.2,"y":0.4}),
            json!({"action":"screenshot","name":"../x"}),
            json!({"action":"screenshot","name":"after"}),
            json!({"action":"tap","x":1.1,"y":0.1}),
            json!({"action":"wait","ms":60001}),
            json!({"action":"shell","command":"x"}),
            json!({"action":"back","serial":"other"}),
            json!({"action":"tap","selector":{}}),
        ] {
            assert!(!scenario(step));
        }
        assert!(scenario(
            json!({"action":"tap","selector":{"description":"Library"}})
        ));
        assert!(scenario(
            json!({"action":"swipe","from":[0.5,0.8],"to":[0.5,0.2],"ms":350})
        ));
    }
}
