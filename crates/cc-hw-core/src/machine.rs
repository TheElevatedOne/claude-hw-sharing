//! What the computer has: CPU threads and which of them share a core, RAM, and whether jobs
//! can get cgroups of their own.

use std::path::{Path, PathBuf};

use crate::paths::Paths;
use crate::util::{GB, field, number, parse_list, read};

#[derive(Clone, Debug, PartialEq)]
pub struct Cpu {
    /// All threads that are switched on, in the order they are handed out: the threads of one core
    /// follow each other, and small cores come last.
    pub order: Vec<usize>,
    /// The threads of each core.
    pub cores: Vec<Vec<usize>>,
}

impl Cpu {
    pub fn threads(&self) -> usize {
        self.order.len()
    }

    /// A made-up CPU for tests: `cores` cores with `per_core` threads each, numbered as most
    /// x86 computers do (thread n and n + cores are one core).
    pub fn made_up(cores: usize, per_core: usize) -> Cpu {
        let cores: Vec<Vec<usize>> =
            (0..cores).map(|c| (0..per_core).map(|t| c + t * cores).collect()).collect();
        Cpu { order: cores.iter().flatten().copied().collect(), cores }
    }
}

/// The threads of this computer. Not from the affinity of this process: the hook may run while
/// its session has only a part of them.
pub fn cpu(sys: &Path) -> Cpu {
    let dir = sys.join("devices/system/cpu");
    let mut online = parse_list(&read(dir.join("online")));
    if online.is_empty() {
        let count = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        online = (0..count).collect();
    }
    let mut cores: Vec<(u64, Vec<usize>)> = Vec::new();
    for &cpu in &online {
        if cores.iter().any(|(_, threads)| threads.contains(&cpu)) {
            continue;
        }
        let base = dir.join(format!("cpu{cpu}"));
        let mut threads = parse_list(&read(base.join("topology/thread_siblings_list")));
        threads.retain(|t| online.contains(t));
        if !threads.contains(&cpu) {
            threads = vec![cpu];
        }
        threads.sort_unstable();
        cores.push((number(base.join("cpufreq/cpuinfo_max_freq")), threads));
    }
    // Small cores are clearly slower; cores that differ by a few percent are the same kind.
    let top = cores.iter().map(|(freq, _)| *freq).max().unwrap_or(0);
    let small = |freq: u64| freq > 0 && (freq as f64) < top as f64 * 0.8;
    cores.sort_by_key(|(freq, threads)| (small(*freq), threads[0]));
    let cores: Vec<Vec<usize>> = cores.into_iter().map(|(_, threads)| threads).collect();
    Cpu { order: cores.iter().flatten().copied().collect(), cores }
}

/// GB of RAM the computer has.
pub fn ram_total(proc: &Path) -> f64 {
    field(&read(proc.join("meminfo")), "MemTotal") as f64 * 1024.0 / GB
}

/// Whether jobs can get cgroups of their own, with a cap on their RAM.
#[derive(Clone, Debug, Default)]
pub struct Cgroups {
    /// cgroup v2 is mounted.
    pub v2: bool,
    /// The cgroup of the user's systemd manager, below which it may make cgroups.
    pub manager: Option<PathBuf>,
    /// The user manager may limit and count RAM.
    pub memory: bool,
    /// The user manager may weigh CPU time.
    pub cpu: bool,
    /// The user manager can be reached.
    pub bus: bool,
}

impl Cgroups {
    /// True when every job gets a scope of its own and all of them a RAM cap.
    pub fn full(&self) -> bool {
        self.v2 && self.manager.is_some() && self.memory && self.bus
    }

    /// What is missing for that, each with what to do about it; empty when nothing is.
    pub fn missing(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.v2 {
            out.push("cgroup v2 is not mounted (boot with systemd.unified_cgroup_hierarchy=1)".into());
        } else if self.manager.is_none() || !self.bus {
            out.push("no systemd user session (log in through a login manager or ssh, or run `loginctl enable-linger`)".into());
        } else if !self.memory {
            out.push(
                "the memory controller is not delegated to the user manager (as root: `systemctl edit user@.service`, \
                 add `[Service]` and `Delegate=cpu memory pids`, then log in again)"
                    .into(),
            );
        }
        out
    }

    /// The directory of a slice of the user manager.
    pub fn slice(&self, slice: &str) -> Option<PathBuf> {
        self.manager.as_ref().map(|m| m.join(slice))
    }
}

pub fn cgroups(paths: &Paths) -> Cgroups {
    if std::env::var_os("CC_HW_NO_CGROUPS").is_some_and(|v| !v.is_empty()) {
        return Cgroups::default();
    }
    let root = paths.sys.join("fs/cgroup");
    let v2 = root.join("cgroup.controllers").is_file();
    let uid = crate::paths::uid();
    let unit = format!("user@{uid}.service");
    // Usually this process runs below the user manager, which says where that is.
    let own = read(paths.proc.join("self/cgroup"));
    let own = own.lines().find_map(|l| l.strip_prefix("0::")).unwrap_or("");
    let manager = match own.find(&unit) {
        Some(at) => Some(root.join(own[..at + unit.len()].trim_start_matches('/'))),
        None => Some(root.join(format!("user.slice/user-{uid}.slice/{unit}"))),
    }
    .filter(|dir| v2 && dir.is_dir());
    let controllers = manager.as_ref().map(|m| read(m.join("cgroup.controllers"))).unwrap_or_default();
    let has = |name: &str| controllers.split_whitespace().any(|c| c == name);
    let bus = crate::paths::runtime_dir().is_some_and(|dir| dir.join("systemd/private").exists() || dir.join("bus").exists());
    Cgroups { v2, memory: has("memory"), cpu: has("cpu"), manager, bus }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// A made-up /sys with these cores: (threads, highest frequency).
    pub(crate) fn sys_with(cores: &[(&[usize], u64)]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let sys = std::env::temp_dir().join(format!("cc-hw-test-sys-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&sys);
        let dir = sys.join("devices/system/cpu");
        let mut all: Vec<usize> = cores.iter().flat_map(|(t, _)| t.iter().copied()).collect();
        all.sort_unstable();
        for (threads, freq) in cores {
            let list = threads.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(",");
            for t in *threads {
                let base = dir.join(format!("cpu{t}"));
                fs::create_dir_all(base.join("topology")).unwrap();
                fs::create_dir_all(base.join("cpufreq")).unwrap();
                fs::write(base.join("topology/thread_siblings_list"), &list).unwrap();
                fs::write(base.join("cpufreq/cpuinfo_max_freq"), freq.to_string()).unwrap();
            }
        }
        fs::write(dir.join("online"), format!("{}-{}\n", all[0], all[all.len() - 1])).unwrap();
        sys
    }

    #[test]
    fn sixteen_threads_in_eight_pairs() {
        let cores: Vec<(Vec<usize>, u64)> = (0..8).map(|c| (vec![c, c + 8], 4_650_000 + (c as u64 % 3) * 20_000)).collect();
        let cores: Vec<(&[usize], u64)> = cores.iter().map(|(t, f)| (t.as_slice(), *f)).collect();
        let sys = sys_with(&cores);
        let cpu = cpu(&sys);
        assert_eq!(cpu.threads(), 16);
        assert_eq!(cpu.order, vec![0, 8, 1, 9, 2, 10, 3, 11, 4, 12, 5, 13, 6, 14, 7, 15]);
        assert_eq!(cpu, Cpu::made_up(8, 2));
        fs::remove_dir_all(sys).unwrap();
    }

    #[test]
    fn eight_threads_without_pairs() {
        let cores: Vec<(Vec<usize>, u64)> = (0..8).map(|c| (vec![c], 3_000_000)).collect();
        let cores: Vec<(&[usize], u64)> = cores.iter().map(|(t, f)| (t.as_slice(), *f)).collect();
        let sys = sys_with(&cores);
        let cpu = cpu(&sys);
        assert_eq!(cpu.order, (0..8).collect::<Vec<_>>());
        assert_eq!(cpu.cores.len(), 8);
        fs::remove_dir_all(sys).unwrap();
    }

    #[test]
    fn small_cores_come_last() {
        // Two big cores with two threads each, numbered after four small ones.
        let sys = sys_with(&[(&[0], 3_400_000), (&[1], 3_400_000), (&[2], 3_400_000), (&[3], 3_400_000), (&[4, 5], 5_100_000), (&[6, 7], 5_100_000)]);
        let cpu = cpu(&sys);
        assert_eq!(cpu.order, vec![4, 5, 6, 7, 0, 1, 2, 3]);
        fs::remove_dir_all(sys).unwrap();
    }

    #[test]
    fn a_thread_that_is_off_does_not_count() {
        let sys = sys_with(&[(&[0, 2], 1), (&[1, 3], 1)]);
        fs::write(sys.join("devices/system/cpu/online"), "0-2\n").unwrap();
        assert_eq!(cpu(&sys).order, vec![0, 2, 1]);
        fs::remove_dir_all(sys).unwrap();
    }
}
