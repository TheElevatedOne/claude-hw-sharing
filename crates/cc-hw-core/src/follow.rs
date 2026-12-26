//! The follower of a job. The hook runs before the shell of a command exists, so it starts this:
//! it finds the shell, moves it into a scope of its own in the slice with the RAM cap, and stays
//! until the job is over. Meanwhile it measures what the job takes, gives it more or fewer CPU
//! threads when other jobs end or start, and notices when the kernel kills one of its processes.

use std::collections::BTreeSet;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::gpu::Reading;
use crate::history::History;
use crate::hook::{log, notes, squash};
use crate::measure::mostly;
use crate::runtime::{Rt, SCOPE, Watch};
use crate::state::{Job, Phase};
use crate::text::ME;
use crate::util::{field, now, read};
use crate::{Take, proc, systemd};

/// Some versions of Claude Code put the text of a command into the environment of its shell.
/// This is not documented; it is read here and nowhere else. Without it the command line of
/// the shell is compared, which holds the same text.
pub const COMMAND_TEXT: &str = "__CLAUDE_CC_COMMAND_TEXT=";

/// The id of the session, which Claude Code gives to everything it starts.
pub const SESSION_ID: &str = "CLAUDE_CODE_SESSION_ID=";

/// How long the follower waits for the state when another process holds it.
const LOCK: Duration = Duration::from_secs(10);

/// What comes after the command text variable in the environment of a process.
fn command_in_environment(pid: i32) -> String {
    let environment = read(format!("/proc/{pid}/environ"));
    environment.split_once(COMMAND_TEXT).map(|(_, rest)| rest.to_string()).unwrap_or_default()
}

/// The shell that runs a command: the child of the session with the same text. A command the
/// user is asked about first may start much later; the session is not kept narrowed for that.
fn find_shell(job: &Job, want: &str, widen: &dyn Fn()) -> Option<i32> {
    let begun = Instant::now();
    let mut widened = false;
    // What was started before the job was booked cannot be it, even with the same text.
    let earliest = (proc::uptime() - (now() - job.since) - 1.0) * proc::ticks();
    // Other children that were looked at often enough to be sure.
    let mut others: Vec<(i32, u32)> = Vec::new();
    while begun.elapsed() < Duration::from_secs(600) && proc::started(job.session_pid).is_some() {
        for pid in proc::children(job.session_pid) {
            if others.iter().any(|(other, looks)| *other == pid && *looks >= 5) {
                continue;
            }
            let Some(born) = proc::started(pid) else { continue };
            let mut text = command_in_environment(pid);
            if text.is_empty() {
                text = read(format!("/proc/{pid}/cmdline"));
            }
            if !want.is_empty() && born as f64 >= earliest && squash(&text).contains(want) {
                return Some(pid);
            }
            // Between fork and exec a new child still looks like the session itself.
            if begun.elapsed() > Duration::from_secs(2) {
                match others.iter_mut().find(|(other, _)| *other == pid) {
                    Some((_, looks)) => *looks += 1,
                    None => others.push((pid, 1)),
                }
            }
        }
        if !widened && begun.elapsed() > Duration::from_secs(45) {
            widen();
            widened = true;
        }
        std::thread::sleep(Duration::from_millis(if begun.elapsed() < Duration::from_secs(20) { 10 } else { 200 }));
    }
    None
}

fn pidfd(pid: i32) -> Option<OwnedFd> {
    // SAFETY: the system call returns a new descriptor or -1; it is owned from here on.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

fn oom_score(pid: i32, score: u32) {
    let _ = std::fs::write(format!("/proc/{pid}/oom_score_adj"), score.to_string());
}

struct Follower<'a> {
    rt: &'a Rt,
    job: Job,
    want: &'a str,
    shell: i32,
    /// The cgroup of the job; none when it could not get one.
    cg: Option<PathBuf>,
    /// The cgroup the shell was started in, and when: programs that detach at once stay there.
    origin: String,
    born: u64,
    /// The CPU threads the job runs on now.
    pinned: BTreeSet<usize>,
    /// Without a cgroup: every process that was seen below the shell.
    family: BTreeSet<i32>,
    seen: Take,
    /// (CPU threads, seconds) and (GPU percent, seconds) of every look.
    cores: Vec<(f64, f64)>,
    percent: Vec<(f64, f64)>,
    spent: f64,
    spent_at: f64,
    drawn: Option<Reading>,
    drawn_at: f64,
    /// It takes more RAM than it booked.
    over: bool,
    killed: bool,
    kills_before: u64,
    told: f64,
}

impl Follower<'_> {
    fn pids(&self) -> Vec<i32> {
        match &self.cg {
            Some(cg) => proc::members(cg),
            None => self.family.iter().copied().filter(|pid| proc::started(*pid).is_some_and(|start| start >= self.born)).collect(),
        }
    }

    /// Whether a process that is not below the shell belongs to this job. With the text of the
    /// command in its environment it does. Without it (Claude Code does not always set it) it
    /// does when it was started by this session and has left it: a program that detached.
    fn belongs_to_the_job(&self, pid: i32) -> bool {
        let environment = read(format!("/proc/{pid}/environ"));
        let session = environment.split('\0').find_map(|variable| variable.strip_prefix(SESSION_ID));
        if let Some((_, text)) = environment.split_once(COMMAND_TEXT) {
            return session.is_none_or(|sid| sid == self.job.sid) && !self.want.is_empty() && squash(text).contains(self.want);
        }
        // The followers of the session's jobs have left it as well; they are no part of a job.
        let own = std::fs::read_link(format!("/proc/{pid}/exe")).ok().is_some_and(|exe| std::env::current_exe().is_ok_and(|me| me == exe));
        session == Some(self.job.sid.as_str()) && !own && !self.below_the_session(pid)
    }

    fn below_the_session(&self, mut pid: i32) -> bool {
        for _ in 0..64 {
            match proc::parent(pid) {
                Some(parent) if parent == self.job.session_pid => return true,
                Some(parent) if parent > 1 => pid = parent,
                _ => return false,
            }
        }
        false
    }

    /// Moves into the scope what the shell started before it was there, and what left the
    /// process tree at once, like `(setsid game &)`: that still has the command in its environment.
    fn gather(&mut self) {
        let mut pids: BTreeSet<i32> = proc::tree(self.shell).into_iter().collect();
        let Some(cg) = &self.cg else {
            self.family.extend(pids);
            return;
        };
        if !self.origin.is_empty() {
            for pid in proc::members(&self.origin) {
                if proc::started(pid).unwrap_or(0) >= self.born && self.belongs_to_the_job(pid) {
                    pids.insert(pid);
                }
            }
        }
        let here = cg.to_string_lossy();
        for pid in pids {
            let at = proc::cgroup(pid);
            // What is in the scope of another job belongs to that one: a job may itself run sessions with jobs.
            let elsewhere = at.rsplit('/').next().is_some_and(|unit| unit.starts_with(SCOPE));
            if !at.is_empty() && at != here && !elsewhere && std::fs::write(cg.join("cgroup.procs"), pid.to_string()).is_ok() {
                oom_score(pid, if self.over { 1000 } else { 400 });
            }
        }
    }

    /// Measures the job, passes that on, and follows changes of its CPU threads.
    fn look(&mut self) {
        let now = now();
        if let (Some(cg), Some(slice)) = (&self.cg, &self.rt.slice) {
            let ram = proc::taken(cg);
            self.seen.ram = self.seen.ram.max(ram);
            let burnt = proc::cpu_seconds(cg);
            if burnt > 0.0 && now - self.spent_at > 0.1 {
                self.cores.push(((burnt - self.spent) / (now - self.spent_at), now - self.spent_at));
                (self.spent, self.spent_at) = (burnt, now);
            }
            if !self.job.kind.flexible() && now - self.drawn_at > 2.5 {
                if let Some(gpu) = &self.rt.gpu {
                    let pids = proc::members(cg);
                    let reading = gpu.read(&pids);
                    if let Some(before) = &self.drawn {
                        self.percent.push((gpu.percent(before, &reading, &pids, true), now - self.drawn_at));
                    }
                    self.seen.vram = self.seen.vram.max(reading.vram());
                    (self.drawn, self.drawn_at) = (Some(reading), now);
                }
            }
            // If the cap is ever reached, the job that takes more than it booked goes first, not its neighbour.
            if (ram > self.job.take.ram + 0.2) != self.over {
                self.over = !self.over;
                for pid in proc::members(cg) {
                    oom_score(pid, if self.over { 1000 } else { 400 });
                }
            }
            // The slice is read first, so that no kill is missed when the cgroup goes away with it.
            let total = proc::oom_kills(slice);
            self.killed |= proc::oom_kills(cg) > 0 || !cg.exists() && total > self.kills_before;
            self.kills_before = total;
            if now - self.told > 15.0 {
                self.told = now;
                (self.seen.cpu, self.seen.gpu) = (mostly(&self.cores), mostly(&self.percent));
                if let Ok(mut st) = self.rt.open(Duration::from_secs(2)) {
                    let round = |v: f64| (v * 100.0).round() / 100.0;
                    if let Some(job) = st.jobs.iter_mut().find(|j| j.id == self.job.id) {
                        job.seen = Some(Take::new(round(self.seen.ram), round(self.seen.cpu), round(self.seen.gpu), round(self.seen.vram)));
                    }
                    let _ = st.save(self.rt);
                }
            }
        } else {
            self.family.extend(proc::tree(self.shell));
        }
        if let Some(job) = self.rt.peek().jobs.iter().find(|j| j.id == self.job.id) {
            let threads: BTreeSet<usize> = match &job.cpus {
                Some(cpus) => cpus.iter().copied().collect(),
                None => self.rt.all_threads(),
            };
            if threads != self.pinned {
                proc::pin(&|| self.pids(), &threads, &self.pinned);
                self.pinned = threads;
            }
        }
    }
}

/// Follows the job with this id. `want` is the text of its command without blanks and quotes.
pub fn run(rt: &Rt, id: &str, want: &str) -> anyhow::Result<()> {
    let Some(job) = rt.peek().jobs.into_iter().find(|j| j.id == id) else { return Ok(()) };
    let all = rt.all_threads();
    // The hook narrowed the session so that the shell was born with its share. The session gets all threads back.
    let narrowed: BTreeSet<usize> = job.narrowed.as_ref().map_or_else(|| all.clone(), |n| n.iter().copied().collect());
    let session = job.session_pid;
    let widen = || proc::pin(&|| vec![session], &all, &narrowed);
    let shell = find_shell(&job, want, &widen);
    widen();
    let Some(shell) = shell else {
        let mut st = rt.open(LOCK)?;
        st.jobs.retain(|j| j.id != id);
        return st.save(rt);
    };
    let target: BTreeSet<usize> = rt.peek().jobs.iter().find(|j| j.id == id).and_then(|j| j.cpus.clone()).map_or_else(|| all.clone(), |c| c.into_iter().collect());
    proc::pin(&|| proc::tree(shell), &target, &all); // in case it was started before the session was narrowed
    for pid in proc::tree(shell) {
        oom_score(pid, 400); // jobs are killed before the programs of the desktop
    }
    let (origin, born) = (proc::cgroup(shell), proc::started(shell).unwrap_or(0));
    let millis = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let scope = format!("{SCOPE}{session}-{}.scope", millis % 1_000_000_000);
    let mut cg = None;
    if let Some(slice) = &rt.slice {
        // Games get more of the CPU than builds when both want it.
        let weight = rt.cgroups.cpu.then_some(if job.kind.flexible() { 30 } else { 100 });
        match systemd::start_scope(&rt.paths.slice, &scope, shell, &format!("{}: {}", job.name, job.what), weight) {
            Ok(()) => {
                cg = Some(slice.join(&scope));
                // A slice without its unit file, or after a restart of the computer, has no cap yet.
                if rt.cap_now().is_none() {
                    if let Err(err) = systemd::set_cap(&rt.paths.slice, rt.limits.jobs_gb) {
                        log(&rt.paths, &format!("the RAM cap was not set: {err}"));
                    }
                }
            }
            Err(err) if proc::started(shell).is_some() => log(&rt.paths, &format!("no scope for {}: {err}", job.what)),
            Err(_) => {}
        }
    }
    let job = {
        // Other jobs may have changed its CPU threads meanwhile, or its booking may have run out.
        let mut st = rt.open(LOCK)?;
        let mut job = st.jobs.iter().find(|j| j.id == id).cloned().unwrap_or(job);
        job.state = Some(Phase::Running);
        job.shell = Some(shell);
        job.since = now();
        job.scope = cg.as_ref().map(|_| scope.clone());
        job.narrowed = None;
        st.jobs.retain(|j| j.id != id);
        st.jobs.push(job.clone());
        st.save(rt)?;
        job
    };

    let begun = now();
    let mut f = Follower {
        rt,
        want,
        shell,
        origin,
        born,
        // Whatever the shell runs on by now is what it was given, not what it chose.
        pinned: proc::affinity(shell).unwrap_or(target),
        family: BTreeSet::new(),
        seen: Take::default(),
        cores: Vec::new(),
        percent: Vec::new(),
        spent: 0.0,
        spent_at: begun,
        drawn: None,
        drawn_at: 0.0,
        over: false,
        killed: false,
        kills_before: rt.slice.as_ref().map_or(0, proc::oom_kills),
        told: begun - 10.0,
        cg,
        job,
    };
    f.gather();

    let exit = pidfd(shell);
    // Reports a kill at once; the cgroup may be gone a moment later.
    let mut events = f.cg.as_ref().and_then(|cg| std::fs::File::open(cg.join("memory.events")).ok());
    if let Some(file) = &events {
        f.killed |= oom_kill_in(file);
    }
    let watch = Watch::new(&rt.paths.run);
    let mut waiting = exit.is_some();
    let mut step = 50;
    while waiting {
        let mut fds = vec![libc::pollfd { fd: exit.as_ref().map_or(-1, |fd| fd.as_raw_fd()), events: libc::POLLIN, revents: 0 }];
        fds.push(libc::pollfd { fd: events.as_ref().map_or(-1, |file| file.as_raw_fd()), events: libc::POLLPRI, revents: 0 });
        fds.push(libc::pollfd { fd: watch.as_ref().map_or(-1, Watch::fd), events: libc::POLLIN, revents: 0 });
        // SAFETY: `fds` holds three entries; a negative descriptor is skipped by poll.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, step) };
        waiting = fds[0].revents == 0;
        if fds[1].revents != 0 {
            match &events {
                Some(file) if readable(file) => f.killed |= oom_kill_in(file),
                _ => events = None,
            }
        }
        if let Some(watch) = &watch {
            watch.drain();
        }
        step = (step * 3).min(1000);
        if waiting && now() - f.job.since < 5.0 {
            f.gather();
        }
        f.look();
    }
    let mut ended = now();
    while rt.runs_on(&f.job, now()) {
        f.look();
        std::thread::sleep(Duration::from_secs(1));
        ended = now();
    }
    (f.seen.cpu, f.seen.gpu) = (mostly(&f.cores), mostly(&f.percent));
    // A daemon that stays may use all threads for the next build.
    proc::pin(&|| f.pids(), &all, &f.pinned);

    let mut st = rt.open(LOCK)?;
    if ended - f.job.since >= 2.0 {
        if let Some(key) = &f.job.key {
            if let Err(err) = History::record(&rt.paths.history, key, ended - f.job.since, f.cg.as_ref().map(|_| &f.seen)) {
                log(&rt.paths, &format!("the run was not remembered: {err}"));
            }
        }
    }
    st.jobs.retain(|j| j.id != id);
    st.save(rt)?;
    if f.killed {
        notes::leave(
            &rt.paths,
            &f.job.sid,
            &format!(
                "HW: Linux killed a process of `{}`, because all jobs together reached the RAM cap and it took {:.1} GB ({:.1} were booked). \
                 It is booked with that from now on, so just start it again. If it still does not fit: fewer parallel jobs, or \
                 `{ME} more <GB> <minutes> \"why\"`, which asks the user for more.",
                f.job.what, f.seen.ram, f.job.take.ram
            ),
        );
    }
    Ok(())
}

fn read_start(file: &std::fs::File) -> Option<String> {
    use std::os::unix::fs::FileExt;
    let mut buffer = [0u8; 999];
    let n = file.read_at(&mut buffer, 0).ok()?;
    Some(String::from_utf8_lossy(&buffer[..n]).into_owned())
}

fn readable(file: &std::fs::File) -> bool {
    read_start(file).is_some()
}

fn oom_kill_in(file: &std::fs::File) -> bool {
    read_start(file).is_some_and(|text| field(&text, "oom_kill") > 0)
}
