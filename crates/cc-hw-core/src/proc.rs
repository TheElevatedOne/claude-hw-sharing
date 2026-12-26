//! Processes and cgroups, read from /proc and /sys/fs/cgroup.
//!
//! Nothing in here, and nothing in cc-hw, sends a signal to a process.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::util::{GB, field, number, read};

const CGROUP: &str = "/sys/fs/cgroup";

/// Clock ticks per second, the unit of start times in /proc.
pub fn ticks() -> f64 {
    // SAFETY: sysconf only reads a constant of the system.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks > 0 { ticks as f64 } else { 100.0 }
}

/// Seconds since the computer started, counting the time it slept.
pub fn uptime() -> f64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime writes into `time`.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
    time.tv_sec as f64 + time.tv_nsec as f64 / 1e9
}

/// Start time of a process in clock ticks since boot; None when it is gone or a zombie.
/// A process is the same one only while pid and start time both match.
pub fn started(pid: i32) -> Option<u64> {
    let stat = read(format!("/proc/{pid}/stat"));
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let state = fields.next()?;
    if state.starts_with(['Z', 'X']) {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

pub fn children(pid: i32) -> Vec<i32> {
    let mut out = Vec::new();
    if let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) {
        for task in tasks.flatten() {
            out.extend(read(task.path().join("children")).split_whitespace().filter_map(|p| p.parse::<i32>().ok()));
        }
    }
    out
}

/// A process and everything below it.
pub fn tree(pid: i32) -> Vec<i32> {
    let mut out = vec![pid];
    let mut at = 0;
    while at < out.len() {
        for child in children(out[at]) {
            if !out.contains(&child) {
                out.push(child);
            }
        }
        at += 1;
    }
    out
}

pub fn parent(pid: i32) -> Option<i32> {
    let stat = read(format!("/proc/{pid}/stat"));
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// The threads of a process.
pub fn tasks(pid: i32) -> Vec<i32> {
    match std::fs::read_dir(format!("/proc/{pid}/task")) {
        Ok(tasks) => tasks.flatten().filter_map(|t| t.file_name().to_string_lossy().parse().ok()).collect(),
        Err(_) => Vec::new(),
    }
}

/// The cgroup of a process as a directory; empty when it is gone.
pub fn cgroup(pid: i32) -> String {
    let text = read(format!("/proc/{pid}/cgroup"));
    match text.trim().rsplit_once("::") {
        Some((_, path)) if !path.is_empty() => format!("{CGROUP}{path}"),
        _ => String::new(),
    }
}

/// The processes in a cgroup.
pub fn members(cg: impl AsRef<Path>) -> Vec<i32> {
    read(cg.as_ref().join("cgroup.procs")).split_whitespace().filter_map(|p| p.parse().ok()).collect()
}

/// GB of RAM a cgroup needs. File cache does not count: the kernel gives it back when somebody
/// wants the RAM.
pub fn taken(cg: impl AsRef<Path>) -> f64 {
    let cg = cg.as_ref();
    taken_of(number(cg.join("memory.current")), &read(cg.join("memory.stat")))
}

pub fn taken_of(current: u64, stat: &str) -> f64 {
    let cache: u64 = ["inactive_file", "active_file", "slab_reclaimable"].iter().map(|name| field(stat, name)).sum();
    current.saturating_sub(cache) as f64 / GB
}

/// How often the kernel killed a process in a cgroup because its RAM ran out.
pub fn oom_kills(cg: impl AsRef<Path>) -> u64 {
    field(&read(cg.as_ref().join("memory.events")), "oom_kill")
}

/// Seconds of CPU time a cgroup has used.
pub fn cpu_seconds(cg: impl AsRef<Path>) -> f64 {
    field(&read(cg.as_ref().join("cpu.stat")), "usage_usec") as f64 / 1e6
}

/// kB of RAM a process holds that is not a file.
pub fn rss_anon(pid: i32) -> u64 {
    field(&read(format!("/proc/{pid}/status")), "RssAnon")
}

/// Readable name of a process: `Game.exe`, `Gradle daemon`, `rustc`.
pub fn program(pid: i32) -> String {
    let line = read(format!("/proc/{pid}/cmdline")).replace('\0', " ");
    program_of(&line).unwrap_or_else(|| read(format!("/proc/{pid}/comm")).trim().to_string())
}

fn program_of(line: &str) -> Option<String> {
    for (word, name) in [("GradleDaemon", "Gradle daemon"), ("KotlinCompileDaemon", "Kotlin daemon"), ("MSBuild", "MSBuild node"), ("VBCSCompiler", "C# compiler server")] {
        if line.contains(word) {
            return Some(name.to_string());
        }
    }
    let lower = line.to_ascii_lowercase();
    for (at, _) in lower.match_indices(".exe") {
        let end = at + 4;
        if lower[end..].chars().next().is_some_and(crate::util::is_word) {
            continue;
        }
        let start = line[..at].rfind(['/', '\\']).map_or(0, |i| i + 1);
        if start < at {
            return Some(line[start..end].to_string());
        }
    }
    let first = line.split(' ').next().unwrap_or("");
    let name = first.rsplit('/').next().unwrap_or("");
    (!name.is_empty()).then(|| name.to_string())
}

/// The CPU threads a thread may run on.
pub fn affinity(tid: i32) -> Option<BTreeSet<usize>> {
    // SAFETY: the kernel writes at most the size of `set`.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        if libc::sched_getaffinity(tid, std::mem::size_of::<libc::cpu_set_t>(), &mut set) != 0 {
            return None;
        }
        Some((0..libc::CPU_SETSIZE as usize).filter(|cpu| libc::CPU_ISSET(*cpu, &set)).collect())
    }
}

pub fn set_affinity(tid: i32, threads: &BTreeSet<usize>) -> bool {
    // SAFETY: `set` is a plain bit set of the size that is passed.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for cpu in threads.iter().filter(|cpu| **cpu < libc::CPU_SETSIZE as usize) {
            libc::CPU_SET(*cpu, &mut set);
        }
        libc::sched_setaffinity(tid, std::mem::size_of::<libc::cpu_set_t>(), &set) == 0
    }
}

/// Lets processes run on other CPU threads, except those that chose their own: only what runs
/// on exactly `before` is moved. It is done a few times, for what they started meanwhile.
pub fn pin(pids: &dyn Fn() -> Vec<i32>, threads: &BTreeSet<usize>, before: &BTreeSet<usize>) {
    if threads == before || threads.is_empty() {
        return;
    }
    for _ in 0..5 {
        let mut moved = false;
        for pid in pids() {
            for tid in tasks(pid) {
                if affinity(tid).as_ref() == Some(before) && set_affinity(tid, threads) {
                    moved = true;
                }
            }
        }
        if !moved {
            break;
        }
    }
}

/// The directory of a scope of a slice.
pub fn scope_dir(slice: &Path, scope: &str) -> PathBuf {
    slice.join(scope)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_cache_is_not_used_ram() {
        // 1.6 GB in the cgroup, of which 1.2 GB are files that were read or written.
        let stat = "anon 400000000\nfile 1250000000\ninactive_file 1000000000\nactive_file 200000000\nslab_reclaimable 50000000\nslab_unreclaimable 3\n";
        let gb = taken_of(1_650_000_000, stat);
        assert!((gb - 0.4 * 1e9 / GB).abs() < 0.001, "{gb}");
        assert_eq!(taken_of(100, stat), 0.0, "never below nothing");
    }

    #[test]
    fn this_process_is_alive_and_a_made_up_one_is_not() {
        let me = std::process::id() as i32;
        assert!(started(me).is_some());
        assert_eq!(started(i32::MAX - 7), None);
        assert!(tree(me).contains(&me));
        assert!(!cgroup(me).is_empty());
        assert!(tasks(me).contains(&me));
        assert!(parent(me).is_some());
    }

    #[test]
    fn names_of_programs() {
        assert_eq!(program_of("/usr/bin/java -cp x org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.5").as_deref(), Some("Gradle daemon"));
        assert_eq!(program_of(r"Z:\games\Thing\Thing.exe -windowed").as_deref(), Some("Thing.exe"));
        assert_eq!(program_of("/opt/wine/bin/wine64 /games/My Game.EXE").as_deref(), Some("My Game.EXE"));
        assert_eq!(program_of("/usr/bin/rustc --crate-name x").as_deref(), Some("rustc"));
        assert_eq!(program_of(""), None);
    }

    #[test]
    fn only_threads_that_did_not_choose_their_own_cpus_are_moved() {
        let me = std::process::id() as i32;
        // A thread of its own, so that the other tests keep their CPUs.
        std::thread::spawn(move || {
            // SAFETY: gettid has no arguments.
            let tid = unsafe { libc::gettid() };
            let all = affinity(tid).unwrap();
            if all.len() < 2 {
                return;
            }
            let first: BTreeSet<usize> = all.iter().copied().take(1).collect();
            let other: BTreeSet<usize> = all.iter().copied().skip(1).take(1).collect();
            assert!(set_affinity(tid, &first));
            pin(&|| vec![me], &all, &other);
            assert_eq!(affinity(tid).unwrap(), first, "it runs on what it chose, not on `before`");
            pin(&|| vec![me], &other, &first);
            assert_eq!(affinity(tid).unwrap(), other);
            assert!(set_affinity(tid, &all));
        })
        .join()
        .unwrap();
    }
}
