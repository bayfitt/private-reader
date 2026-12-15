//! Optional PMU sampling for the isolated userdebug AVD. Never changes a kernel sysctl.
use crate::{counters, device::Device};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Stdio},
};

pub struct Capture {
    child: Option<Child>,
    pid: u32,
}

impl Capture {
    pub fn start(d: &Device<'_>, pid: u32) -> Result<Self> {
        ensure!(
            pid > 1
                && d.shell("getprop ro.debuggable")? == "1"
                && d.shell("getprop ro.kernel.qemu")? == "1",
            "profile requires the userdebug lab emulator"
        );
        // Block the guest workload on stdin so stat starts before the first gesture.
        // The only interpolated value is the checked numeric PID of the Reader.
        let stat=format!("su 0 simpleperf stat --csv --per-thread --group cpu-cycles,instructions -e task-clock,context-switches,page-faults -p {pid} -- timeout 600 sh -c 'echo PROFILE_READY; read -r line'");
        let child = d
            .adb_command(615)?
            .args(["shell", "-T", &stat])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut cap = Self {
            child: Some(child),
            pid,
        };
        let mut line = String::new();
        let out = cap
            .child
            .as_mut()
            .and_then(|c| c.stdout.as_mut())
            .context("missing profiler output")?;
        BufReader::new(out).read_line(&mut line)?;
        ensure!(
            line.trim() == "PROFILE_READY",
            "guest PMU unavailable or Simpleperf not ready"
        );
        Ok(cap)
    }
    pub fn finish(mut self, dir: &Path) -> Result<Value> {
        let child = self.child.as_mut().context("profiler already stopped")?;
        child
            .stdin
            .take()
            .context("missing profiler input")?
            .write_all(b"end\n")?;
        let output = self
            .child
            .take()
            .context("missing profiler")?
            .wait_with_output()?;
        ensure!(
            output.status.success(),
            "guest Simpleperf failed ({})",
            output.status
        );
        let csv = String::from_utf8(output.stdout)?;
        fs::write(dir.join("simpleperf.csv"), &csv)?;
        counters::parse(&csv, self.pid)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // Closing stdin wakes the guest even on an interrupted sample.
            drop(child.stdin.take());
            let _ = child.wait_with_output();
        }
    }
}
