//! What cc-hw asks of the systemd user manager: a scope for every job, in one slice that caps
//! the RAM of all jobs together.

use std::process::{Command, Stdio};

use crate::config::Limits;

fn run(command: &mut Command) -> Result<(), String> {
    match command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output() {
        Ok(done) if done.status.success() => Ok(()),
        Ok(done) => Err(String::from_utf8_lossy(&done.stderr).trim().chars().take(200).collect()),
        Err(err) => Err(err.to_string()),
    }
}

fn megabytes(gb: f64) -> String {
    format!("{:.0}M", gb * 1024.0)
}

/// Sets how much RAM all jobs together get, until the next restart of the computer.
pub fn set_cap(slice: &str, gb: f64) -> Result<(), String> {
    run(Command::new("systemctl").args(["--user", "set-property", "--runtime", slice]).arg(format!("MemoryHigh={}", megabytes(gb - 1.0))).arg(format!("MemoryMax={}", megabytes(gb))))
}

/// Moves a process into a new scope of the slice. The scope goes away with its last process.
/// A killed program does not end the scope: the rest of the job goes on and tells what happened.
pub fn start_scope(slice: &str, scope: &str, pid: i32, description: &str, cpu_weight: Option<u32>) -> Result<(), String> {
    let mut properties: Vec<String> = Vec::new();
    let mut add = |name: &str, kind: &str, value: &str| properties.extend([name.to_string(), kind.to_string(), value.to_string()]);
    add("Slice", "s", slice);
    add("Description", "s", description);
    add("OOMPolicy", "s", "continue");
    add("CollectMode", "s", "inactive-or-failed");
    if let Some(weight) = cpu_weight {
        add("CPUWeight", "t", &weight.to_string());
    }
    let count = properties.len() / 3 + 1;
    run(Command::new("busctl")
        .args(["--user", "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager", "StartTransientUnit", "ssa(sv)a(sa(sv))", "--"])
        .args([scope, "fail", &count.to_string(), "PIDs", "au", "1", &pid.to_string()])
        .args(&properties)
        .arg("0"))
}

/// The unit file of the slice.
pub fn slice_unit(limits: &Limits) -> String {
    format!(
        "# Builds, tests, games and emulators started by Claude Code sessions (cc-hw).\n\
         # All of them together stay below this much RAM, so they cannot freeze the desktop.\n\
         # Written by `cc-hw install` from the config; change `jobs_gb` there and install again.\n\
         [Unit]\n\
         Description=Jobs of Claude Code sessions\n\
         \n\
         [Slice]\n\
         CPUWeight=60\n\
         MemoryHigh={}\n\
         MemoryMax={}\n\
         MemorySwapMax=2G\n",
        megabytes(limits.jobs_gb - 1.0),
        megabytes(limits.jobs_gb)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::File;

    #[test]
    fn the_slice_caps_the_ram_of_all_jobs() {
        let unit = slice_unit(&Limits::new(&File::default(), 16, 31.26));
        assert!(unit.contains("MemoryMax=14336M") && unit.contains("MemoryHigh=13312M") && unit.contains("CPUWeight=60"), "{unit}");
    }
}
