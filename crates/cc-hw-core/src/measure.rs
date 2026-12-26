//! What sessions and the computer use right now.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::gpu::Reading;
use crate::proc;
use crate::runtime::{Rt, SCOPE};
use crate::sessions::Session;
use crate::util::{GB, field, read};

/// What a session runs outside of jobs, so nobody booked it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loose {
    pub cores: f64,
    pub gpu: f64,
    pub vram: f64,
}

/// What a session uses: in its own cgroup and in its jobs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Use {
    /// CPU threads.
    pub cores: f64,
    /// Percent of the GPU.
    pub gpu: f64,
    /// GB of VRAM.
    pub vram: f64,
    /// GB of RAM of the programs it started.
    pub ram: f64,
    /// Its biggest program.
    pub what: String,
    /// Seconds that program has been running.
    pub age: f64,
    pub loose: Loose,
}

/// What the computer has left.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    /// GB of RAM that can still be taken.
    pub avail: f64,
    pub total: f64,
    /// Percent of the last 10 s in which everything waited for RAM.
    pub pressure: f64,
    /// Percent the GPU is busy.
    pub gpu: f64,
    /// The program of the user (of no session) that uses the GPU most, and its percent.
    pub user: (String, f64),
    /// GB of VRAM in use.
    pub vram: f64,
    /// None when the card has no VRAM of its own, or there is no card.
    pub vram_total: Option<f64>,
    /// GB of RAM all jobs together hold.
    pub jobs: f64,
    /// The cap on that as it is set right now; none without a cap.
    pub cap: Option<f64>,
}

/// What was reached or passed in a fifth of the time, from (amount, seconds): a short burst does
/// not count, and neither does the time a script only waits for something.
pub fn mostly(samples: &[(f64, f64)]) -> f64 {
    let mut rest = samples.iter().map(|(_, seconds)| seconds).sum::<f64>() / 5.0;
    let mut sorted: Vec<(f64, f64)> = samples.to_vec();
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    for (amount, seconds) in sorted {
        rest -= seconds;
        if rest <= 0.0 {
            return amount;
        }
    }
    0.0
}

/// The cgroups of the jobs of a session.
pub fn scopes(rt: &Rt, session_pid: i32) -> Vec<PathBuf> {
    let Some(slice) = &rt.slice else { return Vec::new() };
    let prefix = format!("{SCOPE}{session_pid}-");
    let Ok(entries) = std::fs::read_dir(slice) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with(&prefix) && name.ends_with(".scope")
        })
        .map(|e| e.path())
        .collect()
}

/// The cgroups of one session and one look at them.
struct Look {
    /// The session's own cgroup; none when it shares it with another session, so that what
    /// runs there cannot be told apart.
    own: Vec<PathBuf>,
    jobs: Vec<PathBuf>,
    own_pids: Vec<i32>,
    all_pids: Vec<i32>,
    own_cpu: f64,
    all_cpu: f64,
    own_gpu: Option<Reading>,
    all_gpu: Option<Reading>,
}

impl Look {
    fn read(&mut self, rt: &Rt) {
        self.own_pids = self.own.iter().flat_map(proc::members).collect();
        self.all_pids = self.own_pids.iter().copied().chain(self.jobs.iter().flat_map(proc::members)).collect();
        self.own_cpu = self.own.iter().map(proc::cpu_seconds).sum();
        self.all_cpu = self.own_cpu + self.jobs.iter().map(proc::cpu_seconds).sum::<f64>();
        if let Some(gpu) = &rt.gpu {
            // Reading the open files of every process takes time: once, when there are no jobs.
            let all = gpu.read(&self.all_pids);
            self.own_gpu = Some(if self.jobs.is_empty() { all.clone() } else { gpu.read(&self.own_pids) });
            self.all_gpu = Some(all);
        }
    }
}

/// What every session and the computer use, over a short sample of `seconds`.
/// `gpu_job`: the question is about a GPU job, so it matters what the user's own programs do
/// with the GPU even when the card does not tell how busy it is.
pub fn sample(rt: &Rt, live: &BTreeMap<String, Session>, seconds: f64, gpu_job: bool) -> (BTreeMap<String, Use>, Machine) {
    let mut looks: BTreeMap<&str, Look> = live
        .iter()
        .map(|(sid, s)| {
            let shared = live.values().filter(|o| o.cg == s.cg).count() > 1;
            let own = if shared || s.cg.is_empty() { Vec::new() } else { vec![PathBuf::from(&s.cg)] };
            (sid.as_str(), Look { own, jobs: scopes(rt, s.pid), own_pids: Vec::new(), all_pids: Vec::new(), own_cpu: 0.0, all_cpu: 0.0, own_gpu: None, all_gpu: None })
        })
        .collect();
    let begun = Instant::now();
    let mut before: BTreeMap<&str, (f64, f64, Option<Reading>, Option<Reading>)> = BTreeMap::new();
    for (sid, look) in &mut looks {
        look.read(rt);
        before.insert(*sid, (look.own_cpu, look.all_cpu, look.own_gpu.take(), look.all_gpu.take()));
    }
    let mut busy = Vec::new();
    for _ in 0..4 {
        std::thread::sleep(Duration::from_secs_f64(seconds / 4.0));
        if let Some(level) = rt.gpu.as_ref().and_then(|g| g.busy()) {
            busy.push(level);
        }
    }
    let ticks = proc::ticks();
    let mut using = BTreeMap::new();
    for (sid, s) in live {
        let look = looks.get_mut(sid.as_str()).unwrap();
        look.read(rt);
        let passed = begun.elapsed().as_secs_f64().max(0.001);
        let (own_cpu, all_cpu, own_gpu, all_gpu) = before.remove(sid.as_str()).unwrap();
        let percent = |old: &Option<Reading>, new: &Option<Reading>, pids: &[i32]| match (&rt.gpu, old, new) {
            (Some(gpu), Some(old), Some(new)) => gpu.percent(old, new, pids, false),
            _ => 0.0,
        };
        // The session itself and its MCP servers do not count, only what it started later.
        let session_start = proc::started(s.pid).unwrap_or(0) as f64;
        let rss: Vec<(i32, u64)> = look
            .all_pids
            .iter()
            .filter(|pid| **pid != s.pid && proc::started(**pid).unwrap_or(0) as f64 > session_start + 60.0 * ticks)
            .map(|pid| (*pid, proc::rss_anon(*pid) * 1024))
            .collect();
        let big = rss.iter().max_by_key(|(_, bytes)| *bytes).copied();
        using.insert(
            sid.clone(),
            Use {
                cores: (look.all_cpu - all_cpu).max(0.0) / passed,
                gpu: percent(&all_gpu, &look.all_gpu, &look.all_pids),
                vram: look.all_gpu.as_ref().map_or(0.0, Reading::vram),
                ram: rss.iter().map(|(_, bytes)| *bytes).sum::<u64>() as f64 / GB,
                what: big.filter(|(_, bytes)| *bytes as f64 > 0.2 * GB).map(|(pid, _)| proc::program(pid)).unwrap_or_default(),
                age: big.map_or(0.0, |(pid, _)| proc::uptime() - proc::started(pid).unwrap_or(0) as f64 / ticks),
                loose: Loose {
                    cores: (look.own_cpu - own_cpu).max(0.0) / passed,
                    gpu: percent(&own_gpu, &look.own_gpu, &look.own_pids),
                    vram: look.own_gpu.as_ref().map_or(0.0, Reading::vram),
                },
            },
        );
    }

    let mem = read(rt.paths.proc.join("meminfo"));
    let pressure = read(rt.paths.proc.join("pressure/memory"));
    let pressure = pressure.lines().find_map(|l| l.strip_prefix("full avg10=")).and_then(|rest| rest.split(' ').next()?.parse().ok()).unwrap_or(0.0);
    let ours: f64 = using.values().map(|u: &Use| u.gpu).sum();
    let fake = &rt.file.fake;
    let load = if busy.is_empty() { ours } else { busy.iter().sum::<f64>() / busy.len() as f64 };
    let look_for_user = rt.gpu.is_some() && if busy.is_empty() { gpu_job } else { load - ours >= 35.0 };
    let user = match fake.user_gpu {
        Some(percent) => ("a program of the user".to_string(), percent),
        None if look_for_user => user_program(rt, &looks.values().flat_map(|l| l.all_pids.iter().copied()).collect::<Vec<_>>()),
        None => (String::new(), 0.0),
    };
    let machine = Machine {
        avail: fake.avail_gb.unwrap_or(field(&mem, "MemAvailable") as f64 * 1024.0 / GB),
        total: field(&mem, "MemTotal") as f64 * 1024.0 / GB,
        pressure: fake.pressure.unwrap_or(pressure),
        gpu: load,
        user,
        vram: fake.vram_gb.or_else(|| rt.gpu.as_ref().and_then(|g| g.vram_used())).unwrap_or(0.0),
        vram_total: rt.gpu.as_ref().and_then(|g| g.vram_total()),
        jobs: rt.slice.as_ref().map_or(0.0, proc::taken),
        cap: rt.slice.as_ref().map(|_| rt.cap_now().unwrap_or(rt.limits.jobs_gb)),
    };
    (using, machine)
}

/// (name, GPU percent) of the program that uses the GPU most and belongs to no session.
fn user_program(rt: &Rt, skip: &[i32]) -> (String, f64) {
    let Some(gpu) = &rt.gpu else { return (String::new(), 0.0) };
    let Ok(entries) = std::fs::read_dir(&rt.paths.proc) else { return (String::new(), 0.0) };
    let before: Vec<(i32, Reading)> = entries
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<i32>().ok())
        .filter(|pid| !skip.contains(pid))
        .map(|pid| (pid, gpu.read(&[pid])))
        .filter(|(_, reading)| !reading.is_empty())
        .collect();
    std::thread::sleep(Duration::from_millis(250));
    let mut top = (String::new(), 0.0);
    for (pid, old) in &before {
        let percent = gpu.percent(old, &gpu.read(&[*pid]), &[*pid], false);
        if percent > top.1 {
            top = (proc::program(*pid), percent);
        }
    }
    top
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_of_a_fifth_of_the_time() {
        // A script that waits 90% of the time and builds with 8 threads in between: 0, not 8.
        assert_eq!(mostly(&[(8.0, 1.0), (0.0, 9.0)]), 0.0);
        // A game that loads with 16 threads for 5 s and then runs with 6: 6, not 16.
        assert_eq!(mostly(&[(16.0, 5.0), (6.0, 60.0)]), 6.0);
        // A build that uses 8 threads a third of the time: 8.
        assert_eq!(mostly(&[(8.0, 10.0), (1.0, 20.0)]), 8.0);
        assert_eq!(mostly(&[]), 0.0);
    }
}
