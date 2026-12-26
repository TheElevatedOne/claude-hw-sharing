//! The computer cc-hw runs on and the state file all sessions share.

use std::collections::BTreeSet;
use std::fs::File as FsFile;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

use crate::config::{File, Limits};
use crate::decide::Ctx;
use crate::gpu::Gpu;
use crate::machine::{self, Cgroups, Cpu};
use crate::paths::Paths;
use crate::proc;
use crate::state::{Job, Phase, State, VERSION};
use crate::util::{GB, now, number, read};

/// The names of the scopes of jobs: `cchw-job-<session pid>-<number>.scope`.
pub const SCOPE: &str = "cchw-job-";

/// Everything about this computer the commands and the hook need.
pub struct Rt {
    pub paths: Paths,
    pub file: File,
    pub limits: Limits,
    pub cpu: Cpu,
    pub cgroups: Cgroups,
    pub gpu: Option<Gpu>,
    /// The cgroup of the slice all jobs run in; none when jobs get no cgroups.
    pub slice: Option<PathBuf>,
    used: Box<dyn Fn(&Job) -> f64>,
}

impl Rt {
    pub fn new(paths: Paths) -> Rt {
        let (file, _) = File::load(&paths.config);
        Rt::with(paths, file)
    }

    pub fn with(paths: Paths, file: File) -> Rt {
        let cpu = machine::cpu(&paths.sys);
        let limits = Limits::new(&file, cpu.threads(), machine::ram_total(&paths.proc));
        let cgroups = machine::cgroups(&paths);
        let gpu = Gpu::detect(&paths.sys, &paths.proc, file.gpu.as_deref());
        let slice = cgroups.full().then(|| cgroups.slice(&paths.slice)).flatten();
        let dir = slice.clone();
        let used = Box::new(move |job: &Job| match (&dir, &job.scope) {
            (Some(dir), Some(scope)) => proc::taken(dir.join(scope)),
            _ => 0.0,
        });
        Rt { paths, file, limits, cpu, cgroups, gpu, slice, used }
    }

    pub fn ctx(&self) -> Ctx<'_> {
        Ctx {
            now: now(),
            limits: &self.limits,
            order: &self.cpu.order,
            capped: self.slice.is_some(),
            gpu: self.gpu.is_some(),
            vram: self.gpu.as_ref().is_some_and(|g| g.vram_total().is_some()),
            used: &*self.used,
        }
    }

    pub fn all_threads(&self) -> BTreeSet<usize> {
        self.cpu.order.iter().copied().collect()
    }

    /// The cgroup of a job.
    pub fn scope(&self, job: &Job) -> Option<PathBuf> {
        Some(self.slice.as_ref()?.join(job.scope.as_ref()?))
    }

    /// The cap on the RAM of all jobs as it is set right now, in GB; none when there is no cap.
    pub fn cap_now(&self) -> Option<f64> {
        let slice = self.slice.as_ref()?;
        let bytes = number(slice.join("memory.max"));
        (bytes > 0).then_some(bytes as f64 / GB)
    }

    fn state_file(&self) -> PathBuf {
        self.paths.run.join("state.json")
    }

    /// The state as it is right now, without holding it: for a look, not for a change.
    pub fn peek(&self) -> State {
        serde_json::from_str(&read(self.state_file())).unwrap_or_default()
    }

    /// Takes the state: nobody else reads or changes it until it is saved or dropped. Jobs,
    /// waits and answers that are over are taken out.
    /// `patience`: how long to wait for another process that holds it.
    pub fn open(&self, patience: Duration) -> anyhow::Result<Store> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.paths.run).with_context(|| format!("{}", self.paths.run.display()))?;
        let lock = FsFile::create(self.paths.run.join("lock"))?;
        let deadline = Instant::now() + patience;
        // SAFETY: flock only takes the descriptor of a file that stays open in `lock`.
        while unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            if Instant::now() >= deadline {
                bail!("the state is held by another process for more than {:.0} s", patience.as_secs_f64());
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        let path = self.state_file();
        let text = read(&path);
        let mut state = if text.trim().is_empty() {
            State::default()
        } else {
            serde_json::from_str(&text).unwrap_or_else(|err| {
                // Kept for a look; a state that cannot be read must not stop anybody.
                let _ = std::fs::rename(&path, self.paths.run.join("state.json.broken"));
                crate::hook::log(&self.paths, &format!("state.json could not be read and was replaced: {err}"));
                State::default()
            })
        };
        if state.v == 0 {
            state.v = VERSION;
        }
        let before = serde_json::to_vec(&state).unwrap_or_default();
        let mut store = Store { _lock: lock, path, state, before };
        self.reap(&mut store.state);
        Ok(store)
    }

    /// Takes out what is over.
    fn reap(&self, st: &mut State) {
        let now = now();
        let all = self.all_threads();
        let (kept, gone): (Vec<Job>, Vec<Job>) = std::mem::take(&mut st.jobs).into_iter().partition(|j| self.alive(j, now));
        st.jobs = kept;
        for job in gone.iter().filter(|j| j.is(Phase::Granted)) {
            // Its command never started. The session was narrowed for it and must not stay so.
            if let Some(cpus) = &job.narrowed {
                if proc::started(job.session_pid).is_some() {
                    let pid = job.session_pid;
                    proc::pin(&|| vec![pid], &all, &cpus.iter().copied().collect());
                }
            }
        }
        st.queue.retain(|q| {
            now - q.since < 7200.0
                && proc::started(q.session_pid).is_some()
                && match q.pid {
                    Some(pid) => proc::started(pid).is_some(),
                    None => now - q.since < 900.0,
                }
        });
        st.permits.retain(|p| p.until > now);
        st.asked.retain(|_, at| now - *at < 900.0);
        st.said.retain(|_, until| *until > now);
        // Extra RAM ends with its time or its session, but the cap never drops onto a job that still runs.
        if st.more.as_ref().is_some_and(|m| m.granted && (m.until < now || proc::started(m.session_pid).is_none())) {
            st.more = None;
        }
        self.settle_cap(st);
    }

    /// Sets the cap back to the usual one when nobody has more and the jobs fit below it again.
    pub fn settle_cap(&self, st: &State) {
        if !st.more.as_ref().is_some_and(|m| m.granted) {
            if let (Some(slice), Some(cap)) = (&self.slice, self.cap_now()) {
                if cap > self.limits.jobs_gb + 0.1 && proc::taken(slice) < self.limits.jobs_gb - 2.0 {
                    if let Err(err) = crate::systemd::set_cap(&self.paths.slice, self.limits.jobs_gb) {
                        crate::hook::log(&self.paths, &format!("setting the cap back: {err}"));
                    }
                }
            }
        }
    }

    fn alive(&self, job: &Job, now: f64) -> bool {
        let Some(phase) = job.state else { return false };
        if proc::started(job.session_pid).is_none() && phase != Phase::Running {
            return false;
        }
        if phase != Phase::Running {
            return now < job.until; // not started yet, reserved, announced
        }
        if let Some(pattern) = &job.outside {
            return now - job.since < 90.0 || runs_somewhere(pattern);
        }
        job.shell.is_some_and(|shell| proc::started(shell).is_some()) || self.runs_on(job, now)
    }

    /// True while a game, emulator or GPU program lives on after the command that started it.
    pub fn runs_on(&self, job: &Job, now: f64) -> bool {
        if job.kind.flexible() {
            return false;
        }
        let Some(scope) = self.scope(job) else { return false };
        let pids = proc::members(scope);
        !pids.is_empty() && (now - job.since < 60.0 || pids.iter().any(|pid| proc::rss_anon(*pid) > 150_000))
    }
}

/// True when a process has this text in its command line.
fn runs_somewhere(pattern: &str) -> bool {
    let me = std::process::id().to_string();
    let Ok(entries) = std::fs::read_dir("/proc") else { return false };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name != me.as_str() && name.bytes().all(|b| b.is_ascii_digit()) && read(entry.path().join("cmdline")).replace('\0', " ").contains(pattern)
    })
}

/// Tells when the state changes, so that nobody has to look again and again.
pub struct Watch {
    fd: std::os::fd::OwnedFd,
}

impl Watch {
    /// None when the directory cannot be watched; then waiting is only a pause.
    pub fn new(run: &std::path::Path) -> Option<Watch> {
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;
        let _ = std::fs::create_dir_all(run);
        let dir = std::ffi::CString::new(run.as_os_str().as_bytes()).ok()?;
        // SAFETY: the descriptor is new and owned by `Watch` from here on; `dir` is a C string.
        unsafe {
            let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
            if fd < 0 {
                return None;
            }
            let watch = Watch { fd: std::os::fd::OwnedFd::from_raw_fd(fd) };
            // The state is written to a new file that is then given its name.
            (libc::inotify_add_watch(fd, dir.as_ptr(), libc::IN_MOVED_TO) >= 0).then_some(watch)
        }
    }

    pub fn fd(&self) -> i32 {
        self.fd.as_raw_fd()
    }

    /// Forgets the changes so far.
    pub fn drain(&self) {
        let mut buffer = [0u8; 4096];
        // SAFETY: reads at most the size of the buffer; the descriptor does not block.
        while unsafe { libc::read(self.fd(), buffer.as_mut_ptr().cast(), buffer.len()) } > 0 {}
    }

    /// Waits for a change, at most this long. True when there was one.
    pub fn wait(&self, timeout: Duration) -> bool {
        let mut fds = [libc::pollfd { fd: self.fd(), events: libc::POLLIN, revents: 0 }];
        // SAFETY: one valid entry is passed.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 1, timeout.as_millis().min(i32::MAX as u128) as i32) };
        self.drain();
        ready > 0
    }
}

/// The state while this process holds it.
pub struct Store {
    _lock: FsFile,
    path: PathBuf,
    pub state: State,
    /// The state as it was read, to tell whether it changed.
    before: Vec<u8>,
}

impl std::ops::Deref for Store {
    type Target = State;
    fn deref(&self) -> &State {
        &self.state
    }
}

impl std::ops::DerefMut for Store {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.state
    }
}

impl Store {
    /// Hands out the CPU threads anew, writes the state in one step and lets go of it.
    pub fn save(mut self, rt: &Rt) -> anyhow::Result<()> {
        self.state.divide(&rt.ctx());
        let after = serde_json::to_vec(&self.state)?;
        // Everybody who waits looks again when the file changes: an unchanged one is not written,
        // or two that wait would wake each other for ever.
        if after != self.before {
            let tmp = self.path.with_extension(format!("json.{}.tmp", std::process::id()));
            std::fs::write(&tmp, after)?;
            std::fs::rename(&tmp, &self.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;

    fn rt(name: &str) -> Rt {
        let dir = std::env::temp_dir().join(format!("cc-hw-test-rt-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut paths = Paths::new();
        paths.run = dir.join("run");
        paths.history = dir.join("history.json");
        paths.config = dir.join("none.toml");
        paths.slice = "cchwunittest.slice".into();
        let mut rt = Rt::new(paths);
        // No test here may talk to systemd.
        rt.slice = None;
        rt
    }

    fn clean(rt: Rt) {
        std::fs::remove_dir_all(rt.paths.run.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_is_over_is_taken_out() {
        let rt = rt("reap");
        let me = std::process::id() as i32;
        let now = now();
        let gone = i32::MAX - 9;
        let job = |id: &str, phase: Phase, session: i32, until: f64, shell: Option<i32>| Job { id: id.into(), sid: id.into(), session_pid: session, state: Some(phase), until, shell, since: now - 500.0, ..Default::default() };
        let mut st = rt.open(Duration::from_secs(1)).unwrap();
        st.jobs = vec![
            job("runs", Phase::Running, me, 0.0, Some(me)),
            job("shell gone", Phase::Running, me, 0.0, Some(gone)),
            job("session gone but it runs", Phase::Running, gone, 0.0, Some(me)),
            job("claim", Phase::Claim, me, now + 60.0, None),
            job("claim over", Phase::Claim, me, now - 1.0, None),
            job("claim of a closed session", Phase::Claim, gone, now + 60.0, None),
            job("turn", Phase::Turn, me, now + 60.0, None),
            job("granted, never started", Phase::Granted, me, now - 1.0, None),
            Job { id: "queue entry among jobs".into(), session_pid: me, ..Default::default() },
        ];
        let wait = |id: &str, since: f64, pid: Option<i32>| Job { id: id.into(), session_pid: me, since, pid, ..Default::default() };
        st.queue = vec![wait("waits", now - 100.0, Some(me)), wait("its wait died", now - 100.0, Some(gone)), wait("refused lately", now - 100.0, None), wait("refused long ago", now - 1000.0, None)];
        st.asked.insert("a>b".into(), now - 10.0);
        st.asked.insert("c>d".into(), now - 1000.0);
        st.said.insert("a".into(), now + 10.0);
        st.said.insert("b".into(), now - 10.0);
        st.save(&rt).unwrap();
        let st = rt.open(Duration::from_secs(1)).unwrap();
        let ids: Vec<&str> = st.jobs.iter().map(|j| j.id.as_str()).collect();
        assert_eq!(ids, ["runs", "session gone but it runs", "claim", "turn"]);
        let ids: Vec<&str> = st.queue.iter().map(|j| j.id.as_str()).collect();
        assert_eq!(ids, ["waits", "refused lately"]);
        assert_eq!((st.asked.len(), st.said.len(), st.v), (1, 1, VERSION));
        drop(st);
        clean(rt);
    }

    #[test]
    fn a_broken_state_is_replaced_and_kept_for_a_look() {
        let rt = rt("broken");
        std::fs::create_dir_all(&rt.paths.run).unwrap();
        std::fs::write(rt.paths.run.join("state.json"), "{\"jobs\": [{\"kind\": 7").unwrap();
        let mut st = rt.open(Duration::from_secs(1)).unwrap();
        assert!(st.jobs.is_empty());
        st.told.push("x".into());
        st.save(&rt).unwrap();
        assert_eq!(rt.peek().told, ["x"]);
        assert!(rt.paths.run.join("state.json.broken").is_file());
        assert!(read(rt.paths.run.join("errors.log")).contains("could not be read"));
        clean(rt);
    }

    #[test]
    fn the_state_is_held_by_one_process_at_a_time() {
        let rt = rt("lock");
        let first = rt.open(Duration::from_secs(1)).unwrap();
        let begun = Instant::now();
        assert!(rt.open(Duration::from_millis(120)).is_err(), "a second one gives up after its patience");
        assert!(begun.elapsed() >= Duration::from_millis(120) && begun.elapsed() < Duration::from_millis(600));
        drop(first);
        assert!(rt.open(Duration::from_millis(120)).is_ok());
        clean(rt);
    }

    #[test]
    fn saving_hands_out_the_cpu_threads() {
        let rt = rt("divide");
        if rt.cpu.threads() < 8 {
            clean(rt);
            return;
        }
        let me = std::process::id() as i32;
        let build = |sid: &str| Job { id: sid.into(), sid: sid.into(), session_pid: me, kind: Kind::Build, state: Some(Phase::Running), shell: Some(me), since: now(), take: crate::Take::new(1.0, 8.0, 0.0, 0.0), ..Default::default() };
        let mut st = rt.open(Duration::from_secs(1)).unwrap();
        st.jobs = vec![build("a"), build("b")];
        st.save(&rt).unwrap();
        let state = rt.peek();
        let (a, b) = (state.jobs[0].cpus.clone().unwrap(), state.jobs[1].cpus.clone().unwrap());
        assert_eq!(a.len() + b.len(), rt.cpu.threads());
        assert!(a.iter().all(|t| !b.contains(t)));
        clean(rt);
    }
}
