//! The decisions, with made-up sessions and measurements.
//!
//! The first test is the list of checks the `hw` script was developed against, one for one and
//! in the same order: each scenario builds on the state the ones before it left.

use std::collections::{BTreeMap, BTreeSet};

use cc_hw_core::config::{File, Limits};
use cc_hw_core::decide::{Ctx, length, load, request};
use cc_hw_core::history::{Entry, History};
use cc_hw_core::machine::Cpu;
use cc_hw_core::measure::{Loose, Machine, Use};
use cc_hw_core::sessions::Session;
use cc_hw_core::state::{Job, Phase, State};
use cc_hw_core::text::refusal;
use cc_hw_core::{Kind, Take};

const NAMES: [&str; 7] = ["A", "B", "C", "D", "E", "F", "G"];
const PID: i32 = 4242;

fn nothing(_: &Job) -> f64 {
    0.0
}

fn machine() -> Machine {
    Machine { avail: 22.0, total: 31.0, pressure: 0.0, gpu: 0.0, user: (String::new(), 0.0), vram: 1.2, vram_total: Some(12.0), jobs: 0.0, cap: Some(14.0) }
}

/// Sessions that do nothing, except for what is given: (session, CPU threads it uses without a booking).
fn idle(loose: &[(&str, f64)]) -> BTreeMap<String, Use> {
    let mut using: BTreeMap<String, Use> = NAMES.iter().map(|n| (n.to_string(), Use::default())).collect();
    for (name, cores) in loose {
        let u = using.get_mut(*name).unwrap();
        u.cores = *cores;
        u.loose = Loose { cores: *cores, ..Default::default() };
    }
    using
}

#[derive(Default)]
struct Ask {
    m: Option<Machine>,
    using: Option<BTreeMap<String, Use>>,
    /// The process that waits for it when it is refused.
    pid: Option<i32>,
    /// Seconds ago it was first asked for.
    ago: f64,
    /// Seconds it has been running already, when it starts.
    running_for: f64,
}

struct World {
    st: State,
    history: History,
    limits: Limits,
    cpu: Cpu,
    now: f64,
    live: BTreeMap<String, Session>,
    /// The refusal and the wait of the last job that did not start.
    text: String,
    free: f64,
}

impl World {
    fn new(cores: usize, per_core: usize, ram: f64) -> World {
        let cpu = Cpu::made_up(cores, per_core);
        let live = NAMES.iter().map(|n| (n.to_string(), Session { pid: PID, cwd: format!("/w/{}", n.to_lowercase()), name: n.to_string(), ..Default::default() })).collect();
        World {
            st: State::default(),
            history: History::default(),
            limits: Limits::new(&File::default(), cpu.threads(), ram),
            cpu,
            now: 1_800_000_000.0,
            live,
            text: String::new(),
            free: 0.0,
        }
    }

    fn known(&mut self, key: &str, ram: f64, cpu: f64, gpu: f64, vram: f64, seconds: f64) {
        let entry = Entry { seconds: vec![seconds; 3], ram: vec![ram; 3], cpu: vec![cpu; 3], gpu: vec![gpu; 3], vram: vec![vram; 3], ..Default::default() };
        self.history.entries.insert(key.to_string(), entry);
    }

    fn reset(&mut self) {
        self.st = State::default();
    }

    /// Tries to start a job; books it when it fits. Returns "" or the reasons.
    fn ask(&mut self, sid: &str, kind: Kind, key: &str, o: Ask) -> String {
        self.now += 0.001;
        let m = o.m.unwrap_or_else(machine);
        let using = o.using.unwrap_or_else(|| idle(&[]));
        let ctx = Ctx { now: self.now, limits: &self.limits, order: &self.cpu.order, capped: true, gpu: true, vram: true, used: &nothing };
        let mut req = request(sid, PID, sid, kind, &format!("{key} …"), Some(key), &self.history, &ctx);
        let waiting = self.st.queue.iter().position(|q| q.sid == sid && q.kind == kind);
        if let Some(q) = waiting {
            req.asked = self.st.queue[q].asked;
        }
        if o.ago > 0.0 {
            req.asked = self.now - o.ago;
            req.since = self.now - o.ago;
        }
        let found = self.st.blockers(&req, &using, &m, &ctx);
        if !found.is_empty() {
            if let (Some(pid), None) = (o.pid, waiting) {
                self.st.queue.push(Job { pid: Some(pid), ..req.clone() });
            }
            self.text = refusal(&self.st, &req, &self.live, &using, &m, &found, false, &ctx);
            self.free = self.st.free_in(&req, &using, &m, &ctx);
            self.st.divide(&ctx);
            return found.iter().map(|b| format!("{}:{}", b.sid.as_deref().unwrap_or("None"), b.what.name())).collect::<Vec<_>>().join(" | ");
        }
        if let Some(q) = waiting {
            self.st.queue.remove(q);
        }
        let job = Job { state: Some(Phase::Running), shell: Some(PID), since: self.now - o.running_for, id: format!("{sid}{}", self.now), ..req };
        self.st.jobs.push(job);
        self.st.divide(&ctx);
        String::new()
    }

    /// The answer of one session to the last question of another.
    fn say_yes(&mut self, by: &str, to: &str) {
        self.now += 0.001;
        let ctx = Ctx { now: self.now, limits: &self.limits, order: &self.cpu.order, capped: true, gpu: true, vram: true, used: &nothing };
        self.st.answer(by, to, true, None, &ctx);
        self.st.divide(&ctx);
    }

    fn end(&mut self, sid: &str) {
        let at = self.st.jobs.iter().position(|j| j.sid == sid).unwrap();
        self.st.jobs.remove(at);
        let ctx = Ctx { now: self.now, limits: &self.limits, order: &self.cpu.order, capped: true, gpu: true, vram: true, used: &nothing };
        self.st.divide(&ctx);
    }

    /// {session: CPU threads its builds have}
    fn cpus(&self) -> BTreeMap<String, usize> {
        let all = self.cpu.threads();
        self.st.jobs.iter().filter(|j| j.kind.flexible()).map(|j| (j.sid.clone(), j.cpus.as_ref().map_or(all, Vec::len))).collect()
    }

    fn counts(&self) -> Vec<usize> {
        let mut counts: Vec<usize> = self.cpus().into_values().collect();
        counts.sort_unstable();
        counts
    }
}

fn shares(pairs: &[(&str, usize)]) -> BTreeMap<String, usize> {
    pairs.iter().map(|(sid, n)| (sid.to_string(), *n)).collect()
}

fn waiting(pid: i32, ago: f64) -> Ask {
    Ask { pid: Some(pid), ago, ..Default::default() }
}

fn with(m: Machine) -> Ask {
    Ask { m: Some(m), ..Default::default() }
}

fn none() -> Ask {
    Ask::default()
}

#[test]
fn the_checks_of_the_script() {
    use Kind::{Build, Game, Quiet};
    let mut w = World::new(8, 2, 31.26);
    assert_eq!((w.limits.jobs_gb, w.limits.reserve_gb, w.limits.build_threads, w.limits.spare_threads), (14.0, 3.0, 4.0, 2.0));
    w.known("x|game6", 5.2, 5.6, 55.0, 3.0, 60.0);
    w.known("x|build2", 1.7, 9.0, 0.0, 0.0, 60.0);
    w.known("x|elden", 12.7, 13.0, 5.0, 0.2, 240.0);
    w.known("x|elden10", 8.7, 13.0, 3.0, 0.2, 240.0);
    w.known("x|small", 0.8, 6.0, 0.0, 0.0, 30.0);
    w.known("x|heavygpu", 3.0, 3.0, 92.0, 5.0, 60.0);
    w.known("x|lightgpu", 0.6, 2.0, 7.0, 0.4, 60.0);
    w.known("x|light", 0.5, 8.0, 0.0, 0.0, 6.0);
    w.known("x|single", 0.7, 1.1, 0.0, 0.0, 80.0);
    w.known("x|long", 1.5, 9.0, 0.0, 0.0, 600.0);

    assert_eq!(w.ask("A", Game, "x|game6", none()), "", "game 6 GB, 6 threads starts");
    assert_eq!(w.ask("B", Build, "x|build2", none()), "", "a build beside it");
    assert_eq!(w.cpus(), shares(&[("B", 10)]), "  gets 10 threads");
    assert_eq!(w.ask("C", Build, "x|build2", none()), "", "a second build");
    assert_eq!(w.cpus(), shares(&[("B", 5), ("C", 5)]), "  5 threads each");
    assert_eq!(w.ask("D", Build, "x|build2", none()), "", "a third build");
    assert_eq!(w.cpus(), shares(&[("B", 4), ("C", 4), ("D", 4)]), "  4 threads each");
    let all: BTreeSet<usize> = w.st.jobs.iter().filter_map(|j| j.cpus.clone()).flatten().collect();
    assert_eq!(all.len(), 12, "  no thread twice");
    let r = w.ask("E", Build, "x|build2", none());
    assert!(r.contains("cpu") && !r.contains("ram"), "a fourth build waits for CPU: {r}");
    assert!(!w.text.contains("SendMessage"), "  a build needs no question");
    w.end("A");
    assert_eq!(w.counts(), vec![5, 5, 6], "game over: the builds share all 16");
    assert_eq!(w.ask("E", Build, "x|build2", none()), "", "now the fourth fits");
    assert_eq!(w.counts(), vec![4, 4, 4, 4], "  4 each");
    w.end("B");
    w.end("C");
    w.end("D");
    assert_eq!(w.cpus(), shares(&[("E", 16)]), "the last build gets all");

    w.reset();
    w.ask("B", Build, "x|long", none());
    w.ask("C", Build, "x|build2", none());
    let r = w.ask("A", Game, "x|elden", waiting(PID, 30.0));
    assert!(r.contains("ram"), "Elden (13 GB) waits for two builds: {r}");
    assert_eq!(w.ask("D", Build, "x|long", none()), "A:queue", "a long build may not overtake Elden");
    assert!(!w.text.contains("SendMessage"), "  no question then");
    assert_eq!(w.ask("D", Build, "x|small", none()), "", "a short one that ends in time may");
    assert_eq!(w.ask("E", Build, "x|light", none()), "", "a light one always may");
    for sid in ["B", "C", "D", "E"] {
        w.end(sid);
    }
    assert_eq!(w.ask("A", Game, "x|elden", none()), "", "all done: Elden starts");
    let r = w.ask("B", Build, "x|small", none());
    assert!(r.contains("ram"), "beside Elden no build: {r}");
    assert!(w.text.contains("HW? B wants"), "  it is asked: {}", w.text);
    w.reset();
    w.ask("A", Game, "x|elden10", none());
    assert_eq!(w.ask("B", Build, "x|small", none()), "", "Elden with 10 GB leaves room for a small build");
    assert_ne!(w.ask("C", Build, "x|small", none()), "", "  but not for a second one");

    w.reset();
    assert_eq!(w.ask("A", Game, "y|g1", none()), "", "unknown game");
    assert_eq!(w.ask("B", Game, "z|g2", none()), "", "second unknown game");
    let r = w.ask("C", Game, "w|g3", none());
    assert!(r.contains("gpu"), "third game waits: {r}");
    w.reset();
    w.ask("A", Game, "x|heavygpu", none());
    assert_eq!(w.ask("B", Game, "x|game6", none()), "A:gpu", "heavy game + game6 waits for the GPU");
    assert_eq!(w.ask("B", Game, "x|lightgpu", none()), "", "heavy game + light GPU program");
    let r = w.ask("C", Game, "x|lightgpu", with(Machine { vram: 11.4, ..machine() }));
    assert!(r.contains("vram"), "VRAM full: waits: {r}");
    let users_game = || Machine { user: ("Game.exe".into(), 80.0), ..machine() };
    assert_eq!(w.ask("D", Game, "x|lightgpu", with(users_game())), "None:user", "the user's game: no GPU job");
    assert_eq!(w.ask("D", Build, "x|build2", with(users_game())), "", "  but builds");

    w.reset();
    assert_eq!(w.ask("A", Quiet, "q", none()), "", "quiet when idle");
    assert_eq!(w.ask("B", Build, "x|small", none()), "A:quiet", "quiet stops a build");
    assert_eq!(w.ask("B", Build, "x|light", none()), "A:quiet", "quiet stops a light one too");
    w.ask("B", Build, "x|build2", none());
    assert!(w.text.contains("4 CPU threads;"), "  the question names what it will get: {}", w.text);
    w.ask("B", Build, "x|build2", waiting(PID, 0.0));
    w.say_yes("A", "B");
    assert_eq!(w.ask("B", Build, "x|build2", none()), "", "quiet said yes: the build runs");
    assert_eq!(w.cpus(), shares(&[("B", 4)]), "  with 4 threads, not all");
    assert_eq!(w.ask("B", Build, "x|small", none()), "", "  another small build too");
    assert_eq!(w.ask("B", Game, "x|lightgpu", none()), "A:quiet", "  a game not, nobody asked for that");
    assert!(w.ask("C", Build, "x|small", none()).contains("A:quiet"), "  and no other session");
    w.reset();
    w.ask("B", Build, "x|long", none());
    let r = w.ask("A", Quiet, "q", waiting(PID, 20.0));
    assert!(r.contains("B:quiet"), "quiet waits for a build: {r}");
    assert_eq!(w.ask("C", Build, "x|long", none()), "A:queue", "a new long build waits behind quiet");
    w.end("B");
    w.reset();
    w.ask("B", Build, "x|long", Ask { m: Some(Machine { avail: 4.0, ..machine() }), ..waiting(PID, 20.0) });
    assert_eq!(w.ask("A", Quiet, "q", none()), "B:queue", "quiet may not overtake a waiting build");

    w.reset();
    let little = || Machine { avail: 5.0, ..machine() };
    assert_eq!(w.ask("A", Build, "n|new", Ask { m: Some(little()), ..waiting(PID, 9.0) }), "None:ram", "little RAM free: 3 GB build waits");
    assert_eq!(w.ask("B", Build, "x|small", with(little())), "", "  that does not stop a small one");
    let r = w.ask("C", Build, "x|build2", with(Machine { jobs: 13.0, ..machine() }));
    assert!(r.contains("ram"), "RAM held by daemons counts: {r}");
    w.reset();
    w.ask("A", Build, "x|single", none());
    w.ask("B", Build, "x|build2", none());
    assert_eq!(w.cpus(), shares(&[("A", 2), ("B", 14)]), "a single-threaded job gets 2, the other 14");
    w.reset();
    w.ask("A", Build, "x|build2", none());
    w.ask("A", Build, "x|small", none());
    w.ask("B", Build, "x|build2", none());
    assert_eq!(w.cpus(), shares(&[("A", 8), ("B", 8)]), "two builds of one session share its half");
    w.reset();
    w.ask("A", Game, "x|game6", none());
    w.ask("B", Build, "x|long", none());
    w.ask("C", Game, "x|elden", waiting(PID, 5.0));
    assert_eq!(w.ask("A", Build, "x|long", none()), "", "a session with a running game goes on");
    w.reset();
    w.ask("A", Game, "x|game6", none());
    let claim = Job { state: Some(Phase::Claim), until: w.now + 99.0, id: "c".into(), ..w.st.jobs[0].clone() };
    w.st.jobs.push(claim);
    let ctx = Ctx { now: w.now, limits: &w.limits, order: &w.cpu.order, capped: true, gpu: true, vram: true, used: &nothing };
    assert_eq!(load(&w.st.jobs, &ctx).cpu, 6.0, "a claim and the game it announced count once");
    w.reset();
    let loose = || Ask { using: Some(idle(&[("A", 15.0)])), ..Default::default() };
    assert_eq!(w.ask("B", Build, "x|build2", loose()), "A:cpu", "loose program with 14 threads blocks a build");
    assert!(w.text.contains("HW? B"), "  asks about it: {}", w.text);
    w.ask("B", Build, "x|build2", Ask { pid: Some(PID), ..loose() });
    w.say_yes("A", "B");
    assert_eq!(w.ask("B", Build, "x|build2", loose()), "", "  a yes helps");
    let soak = || {
        let mut using = idle(&[("A", 9.0)]);
        using.get_mut("A").unwrap().age = 300.0;
        using
    };
    w.reset();
    assert_eq!(w.ask("C", Quiet, "q", Ask { using: Some(soak()), ..waiting(PID, 60.0) }), "A:quiet", "quiet waits for a program nobody announced");
    assert_eq!(w.ask("B", Build, "x|small", Ask { using: Some(soak()), ..Default::default() }), "", "  meanwhile a 30 s build may run");
    assert_eq!(length(&Job { minutes: Some(3.0), ..Default::default() }), 180.0, "  a claimed game of 3 minutes too");
    assert_eq!(w.ask("D", Build, "x|long", Ask { using: Some(soak()), ..Default::default() }), "C:queue", "  a 10 min build not");
    w.reset();
    w.ask("A", Game, "x|elden10", Ask { running_for: 5.0, ..Default::default() });
    w.ask("C", Quiet, "q", waiting(PID, 60.0));
    assert_eq!(w.ask("B", Build, "n|new2", none()), "", "quiet waits for a 4 min game, a build of unknown length may run");
    w.reset();
    w.ask("A", Build, "x|small", Ask { running_for: 20.0, ..Default::default() });
    w.ask("B", Quiet, "q", none());
    assert_eq!(w.free.round(), 10.0, "free in about 10 s");
    w.reset();
    w.ask("A", Build, "x|small", Ask { running_for: 330.0, ..Default::default() });
    w.ask("B", Quiet, "q", none());
    assert_eq!(w.free.round(), 300.0, "5 min overdue: maybe 5 min more");
}

/// Nothing assumes 16 threads, pairs of threads, or 31 GB.
#[test]
fn a_smaller_computer_without_thread_pairs() {
    use Kind::{Build, Game};
    let mut w = World::new(8, 1, 15.5);
    assert_eq!((w.limits.jobs_gb, w.limits.reserve_gb, w.limits.build_threads, w.limits.spare_threads), (7.0, 2.0, 2.0, 1.0));
    w.known("x|build", 1.0, 6.0, 0.0, 0.0, 120.0);
    w.known("x|game", 2.0, 3.6, 40.0, 2.0, 600.0);
    let small = || Machine { avail: 11.0, total: 15.5, cap: Some(7.0), ..machine() };
    let ask = |w: &mut World, sid: &str, kind: Kind, key: &str| w.ask(sid, kind, key, with(small()));

    assert_eq!(ask(&mut w, "A", Build, "x|build"), "");
    assert_eq!(w.cpus(), shares(&[("A", 8)]), "one build alone has all 8");
    assert_eq!(ask(&mut w, "B", Build, "x|build"), "");
    assert_eq!(w.cpus(), shares(&[("A", 4), ("B", 4)]));
    let threads = |w: &World, sid: &str| w.st.jobs.iter().find(|j| j.sid == sid).unwrap().cpus.clone().unwrap();
    assert_eq!((threads(&w, "A"), threads(&w, "B")), (vec![0, 1, 2, 3], vec![4, 5, 6, 7]));
    assert_eq!(ask(&mut w, "C", Build, "x|build"), "");
    assert_eq!(w.counts(), vec![2, 3, 3]);
    assert_eq!(ask(&mut w, "D", Build, "x|build"), "");
    assert_eq!(w.counts(), vec![2, 2, 2, 2], "four builds with the least of 2 threads fill 8");
    let r = ask(&mut w, "E", Build, "x|build");
    assert!(r.contains("cpu"), "a fifth would need more than 8 + 1: {r}");

    w.reset();
    assert_eq!(ask(&mut w, "A", Game, "x|game"), "");
    assert_eq!(ask(&mut w, "B", Build, "x|build"), "");
    assert_eq!(w.cpus(), shares(&[("B", 4)]), "the game books 4 threads, the build gets the other 4");
    assert_eq!(threads(&w, "B"), vec![4, 5, 6, 7], "the last ones, the game keeps the first");
    assert_eq!(ask(&mut w, "C", Build, "x|build"), "");
    assert_eq!(w.cpus(), shares(&[("B", 2), ("C", 2)]));
    let r = ask(&mut w, "D", Build, "x|build");
    assert!(r.contains("cpu"), "4 + 2 + 2 + 2 is more than 8 + 1: {r}");
    // 7 GB for all jobs: 2.3 + 1.15 + 1.15 are booked, a job that takes 3 GB does not fit.
    w.known("x|big", 2.6, 2.0, 0.0, 0.0, 20.0);
    let r = ask(&mut w, "E", Build, "x|big");
    assert!(r.contains("ram"), "{r}");
}

/// Without a GPU nothing is booked on one, so games only wait for RAM and CPU threads.
#[test]
fn a_computer_without_a_gpu() {
    let mut w = World::new(4, 2, 15.5);
    let ctx = Ctx { now: w.now, limits: &w.limits, order: &w.cpu.order, capped: true, gpu: false, vram: false, used: &nothing };
    let job = request("A", PID, "A", Kind::Game, "game", Some("p|game"), &w.history, &ctx);
    assert_eq!(job.take, Take::new(4.0, 6.0, 0.0, 0.0));
    let ctx = Ctx { vram: false, gpu: true, ..ctx };
    assert_eq!(request("A", PID, "A", Kind::Game, "game", Some("p|game"), &w.history, &ctx).take, Take::new(4.0, 6.0, 60.0, 0.0));
    w.reset();
}
