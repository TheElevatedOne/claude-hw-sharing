//! The decisions: what a job books, whether it may start, who is in its way, and which CPU
//! threads each session that builds gets.
//!
//! Nothing in here looks at the computer. State, measurements and the clock come in, an answer
//! goes out, so every decision can be tested with made-up sessions and numbers.

use std::collections::{BTreeMap, BTreeSet};

use crate::config::Limits;
use crate::history::{Entry, History};
use crate::measure::{Machine, Use};
use crate::state::{Job, Permit, Phase, State};
use crate::{Kind, PARTS, Part, Take, Uses};

/// What the decisions need to know besides the state.
pub struct Ctx<'a> {
    /// Seconds since 1970.
    pub now: f64,
    pub limits: &'a Limits,
    /// The CPU threads in the order they are handed out: the threads of one core follow each other.
    pub order: &'a [usize],
    /// Jobs run below a RAM cap.
    pub capped: bool,
    /// There is a GPU, and it has VRAM of its own.
    pub gpu: bool,
    pub vram: bool,
    /// GB of RAM the cgroup of a job holds right now.
    pub used: &'a dyn Fn(&Job) -> f64,
}

impl Ctx<'_> {
    pub fn threads(&self) -> f64 {
        self.order.len() as f64
    }
}

/// What can be in the way of a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Quiet,
    /// A program of the user, of no session.
    User,
    Gpu,
    Vram,
    Ram,
    Cpu,
    /// A job that asked earlier and would have to wait longer.
    Queue,
}

impl Resource {
    pub fn name(self) -> &'static str {
        match self {
            Resource::Quiet => "quiet",
            Resource::User => "user",
            Resource::Gpu => "gpu",
            Resource::Vram => "vram",
            Resource::Ram => "ram",
            Resource::Cpu => "cpu",
            Resource::Queue => "queue",
        }
    }
}

/// One thing that keeps a job from starting.
#[derive(Clone, Debug, PartialEq)]
pub struct Blocker {
    /// The session in the way; none when it is the user or the computer.
    pub sid: Option<String>,
    pub what: Resource,
    pub why: String,
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Rounds halves to the even neighbour.
fn round_even(value: f64) -> f64 {
    let floor = value.floor();
    match value - floor {
        d if d < 0.5 => floor,
        d if d > 0.5 => floor + 1.0,
        _ if floor % 2.0 == 0.0 => floor,
        _ => floor + 1.0,
    }
}

fn sum_by<T>(items: impl IntoIterator<Item = T>, amount: impl Fn(T) -> f64) -> f64 {
    items.into_iter().map(amount).sum()
}

/// What a job will take: as much as its last runs, or runs of the same script with other
/// arguments, or a guess.
pub fn expected(kind: Kind, key: Option<&str>, known: Option<&Entry>, history: &History, ctx: &Ctx) -> Take {
    let mut take = ctx.limits.guess(kind);
    let flexible = kind.flexible();
    let mut runs: Vec<&Entry> = known.filter(|k| !k.ram.is_empty() || !k.peak.is_empty()).into_iter().collect();
    if runs.is_empty() && !flexible {
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            let script = key.split(' ').next().unwrap_or("");
            runs = history.entries.iter().filter(|(k, _)| k.split(' ').next() == Some(script)).map(|(_, v)| v).collect();
        }
    }
    let numbers = |list: &dyn Fn(&Entry) -> &[f64]| -> Vec<f64> {
        let mut all: Vec<f64> = runs.iter().flat_map(|run| list(run).iter().copied()).collect();
        all.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        all
    };
    for part in PARTS {
        let seen = numbers(&|run| run.part(part));
        if !seen.is_empty() {
            // Of one command the highest; of several commands of one script the upper quartile.
            take.set(part, if runs.len() == 1 { seen[seen.len() - 1] } else { seen[seen.len() * 3 / 4] });
        }
    }
    if !numbers(&|run| &run.ram).is_empty() {
        take.ram *= 1.15;
        if flexible {
            take.cpu *= 1.25;
        }
    } else if let Some(old) = numbers(&|run| &run.peak).last() {
        take.ram = take.ram.min(*old);
    }
    if kind != Kind::Quiet {
        take.ram = take.ram.max(0.3);
        take.cpu = (take.cpu - 0.2).ceil().max(1.0).min(ctx.threads());
    }
    if !ctx.gpu {
        take.gpu = 0.0;
    }
    if !ctx.vram {
        take.vram = 0.0;
    }
    Take::new(round1(take.ram), round1(take.cpu), round1(take.gpu), round1(take.vram))
}

/// A job somebody wants to start, with what it probably takes.
pub fn request(sid: &str, session_pid: i32, name: &str, kind: Kind, label: &str, key: Option<&str>, history: &History, ctx: &Ctx) -> Job {
    let known = key.and_then(|k| history.get(k));
    let mut times: Vec<f64> = known.map(|k| k.seconds.clone()).unwrap_or_default();
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let usual = (!times.is_empty()).then(|| times[times.len() / 2]);
    let light = times.len() >= 3 && usual.is_some_and(|u| u <= ctx.limits.light_seconds) && times[(times.len() as f64 * 0.8) as usize] <= 60.0;
    let measured = known.is_some_and(|k| !k.ram.is_empty());
    let mut take = expected(kind, key, known, history, ctx);
    if light && !measured {
        take.ram = take.ram.min(1.5);
    }
    Job {
        sid: sid.to_string(),
        session_pid,
        name: name.to_string(),
        kind,
        what: label.to_string(),
        key: key.map(str::to_string),
        usual,
        take,
        known: measured,
        light: light && kind.flexible(),
        since: ctx.now,
        asked: ctx.now,
        ..Default::default()
    }
}

/// What a job takes or may still come to take.
pub fn holds(job: &Job, ctx: &Ctx) -> Take {
    let mut out = job.take;
    let age = ctx.now - job.since;
    let linking = job.kind.flexible(); // a build may need the most RAM at its end
    if let Some(seen) = &job.seen {
        for part in PARTS {
            let settle = if part != Part::Ram {
                60.0
            } else if linking {
                180.0
            } else {
                90.0
            };
            if job.known || age < settle {
                out.set(part, out.get(part).max(seen.get(part)));
            } else {
                // It began with a guess; by now its own numbers say more.
                out.set(part, seen.get(part) * 1.2);
            }
        }
    }
    if linking {
        // It gets more threads when there are more; this is the least.
        out.cpu = out.cpu.min(ctx.limits.build_threads);
    }
    out
}

/// The jobs without the claims whose program runs by now and has a booking of its own.
pub fn once<'a>(jobs: impl IntoIterator<Item = &'a Job>) -> Vec<&'a Job> {
    let jobs: Vec<&Job> = jobs.into_iter().collect();
    let begun: Vec<(&str, Uses)> =
        jobs.iter().filter(|j| j.is(Phase::Granted) || j.is(Phase::Running)).map(|j| (j.sid.as_str(), j.kind.uses())).collect();
    jobs.iter().copied().filter(|j| !j.is(Phase::Claim) || !begun.contains(&(j.sid.as_str(), j.kind.uses()))).collect()
}

/// What jobs take together. The builds and tests of one session share one part of the CPU.
pub fn load<'a>(jobs: impl IntoIterator<Item = &'a Job>, ctx: &Ctx) -> Take {
    let mut total = Take::default();
    let mut builds: BTreeMap<&str, f64> = BTreeMap::new();
    for job in once(jobs) {
        let held = holds(job, ctx);
        for part in PARTS {
            if part == Part::Cpu && job.kind.flexible() {
                let most = builds.entry(job.sid.as_str()).or_insert(0.0);
                *most = most.max(held.cpu);
            } else {
                total.set(part, total.get(part) + held.get(part));
            }
        }
    }
    total.cpu += builds.values().sum::<f64>();
    total
}

/// True if a yes was for this job, or for another one of its kind and size.
pub fn covers(permit: &Permit, req: &Job, ctx: &Ctx) -> bool {
    let Some(asked) = &permit.take else { return false };
    let take = holds(req, ctx);
    permit.uses == Some(req.kind.uses())
        && [(Part::Ram, 0.5), (Part::Cpu, 1.0), (Part::Gpu, 10.0), (Part::Vram, 0.5)].iter().all(|(part, more)| take.get(*part) <= asked.get(*part) * 1.5 + more)
}

/// What runs in sessions without a booking and is big enough to matter, in the form of jobs.
pub fn strangers(using: &BTreeMap<String, Use>, ctx: &Ctx) -> Vec<Job> {
    using
        .iter()
        .filter(|(_, u)| u.loose.cores >= 3.0 || u.loose.gpu >= 15.0)
        .map(|(sid, u)| Job {
            sid: sid.clone(),
            kind: Kind::Game,
            state: Some(Phase::Running),
            since: ctx.now - u.age,
            known: true,
            take: Take::new(0.0, u.loose.cores, u.loose.gpu, u.loose.vram),
            ..Default::default()
        })
        .collect()
}

/// Seconds a job will probably still run. What is unknown or overdue may well take as long again.
pub fn left(job: &Job, ctx: &Ctx) -> f64 {
    if job.is(Phase::Claim) {
        return (job.until - ctx.now).max(0.0);
    }
    let age = ctx.now - job.since;
    match job.usual.filter(|u| *u != 0.0) {
        Some(usual) if age < usual => usual - age,
        Some(usual) => (age - usual).max(30.0),
        None => age.max(60.0),
    }
}

/// Seconds a job will probably take, before it starts.
pub fn length(req: &Job) -> f64 {
    req.usual.filter(|u| *u != 0.0).unwrap_or(60.0 * req.minutes.unwrap_or(2.0))
}

impl State {
    /// GB all jobs together may take when this session starts one.
    pub fn limit(&self, sid: &str, ctx: &Ctx) -> f64 {
        if !ctx.capped {
            return f64::INFINITY;
        }
        match &self.more {
            Some(more) if more.granted && more.sid == sid && more.until > ctx.now => more.gb,
            _ => ctx.limits.jobs_gb,
        }
    }

    /// True if these jobs fit side by side on an otherwise idle computer.
    fn together(&self, jobs: &[&Job], limit: f64, machine: &Machine, ctx: &Ctx) -> bool {
        if jobs.iter().any(|j| j.kind == Kind::Quiet) {
            let sessions: BTreeSet<&str> = jobs.iter().filter(|j| j.kind != Kind::Emulator).map(|j| j.sid.as_str()).collect();
            if sessions.len() > 1 {
                return false;
            }
        }
        let total = load(jobs.iter().copied(), ctx);
        let vram_fits = machine.vram_total.is_none_or(|all| total.vram <= all - 1.5) || jobs.iter().filter(|j| j.take.vram >= 0.3).count() < 2;
        load(jobs.iter().copied().filter(|j| j.inside()), ctx).ram <= limit
            && total.cpu <= ctx.threads() + ctx.limits.spare_threads
            && total.gpu <= ctx.limits.gpu_load
            && vram_fits
    }

    /// Seconds until enough jobs of others will have ended for this one to fit.
    pub fn free_in(&self, req: &Job, using: &BTreeMap<String, Use>, machine: &Machine, ctx: &Ctx) -> f64 {
        let loose = strangers(using, ctx);
        let mut jobs: Vec<&Job> = self.jobs.iter().chain(loose.iter()).filter(|j| j.sid != req.sid && !j.light).collect();
        jobs.sort_by(|a, b| left(a, ctx).partial_cmp(&left(b, ctx)).unwrap_or(std::cmp::Ordering::Equal));
        let limit = self.limit(&req.sid, ctx);
        let mut seconds = 0.0;
        while !jobs.is_empty() {
            let mut all = jobs.clone();
            all.push(req);
            if self.together(&all, limit, machine, ctx) {
                break;
            }
            seconds = left(jobs.remove(0), ctx);
        }
        seconds
    }

    /// True if a job that waits (`q`) had to wait longer because this one started first.
    fn overtakes(&self, req: &Job, q: &Job, using: &BTreeMap<String, Use>, machine: &Machine, ctx: &Ctx) -> bool {
        let limit = self.limit(&q.sid, ctx);
        let free = machine.avail + machine.jobs - ctx.limits.reserve_gb;
        if free < q.take.ram.min(limit - 1.0) || q.kind.uses() == Uses::Gpu && machine.user.1 >= 35.0 {
            return false; // what the user runs keeps it from starting, not this
        }
        let mut all: Vec<&Job> = self.jobs.iter().filter(|j| j.sid != q.sid && !j.light && j.asked > q.since).collect();
        all.push(req);
        all.push(q);
        if self.together(&all, limit, machine, ctx) {
            return false;
        }
        length(req) * 1.3 > self.free_in(q, using, machine, ctx)
    }

    /// What keeps a job from starting; empty when it can start. The first one is told to the session.
    pub fn blockers(&self, req: &Job, using: &BTreeMap<String, Use>, machine: &Machine, ctx: &Ctx) -> Vec<Blocker> {
        let (me, kind) = (req.sid.as_str(), req.kind);
        let want = holds(req, ctx);
        // A yes covers running beside what ran at that time.
        let allowed: BTreeMap<&str, f64> = self.permits.iter().filter(|p| p.to == me && covers(p, req, ctx)).map(|p| (p.by.as_str(), p.at)).collect();
        let loose = strangers(using, ctx);
        let others: Vec<&Job> = self
            .jobs
            .iter()
            .filter(|j| j.sid != me && !j.light && j.since > allowed.get(j.sid.as_str()).copied().unwrap_or(0.0))
            .chain(loose.iter().filter(|j| j.sid != me && !allowed.contains_key(j.sid.as_str())))
            .collect();
        let ends = |sid: &str| self.of(sid, &[]).iter().map(|j| left(j, ctx)).fold(None, |most: Option<f64>, s| Some(most.map_or(s, |m| m.max(s)))).unwrap_or(600.0);
        let by_time = |a: &f64, b: &f64| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal);
        // {session: what it holds of the CPU or the GPU}
        let shares = |part: Part| -> BTreeMap<&str, f64> {
            let sids: BTreeSet<&str> = others.iter().map(|j| j.sid.as_str()).collect();
            sids.into_iter()
                .map(|sid| (sid, load(others.iter().copied().filter(|j| j.sid == sid), ctx).get(part)))
                .filter(|(_, amount)| *amount >= 1.0)
                .collect()
        };
        // The session that holds the most; of equal ones the first by id.
        let most = |held: &BTreeMap<&str, f64>, skip: &str| -> Option<String> {
            let mut top: Option<(&str, f64)> = None;
            for (sid, amount) in held {
                if *sid != skip && top.is_none_or(|(_, best)| *amount > best) {
                    top = Some((sid, *amount));
                }
            }
            top.map(|(sid, _)| sid.to_string())
        };
        let mut out = Vec::new();

        if let Some(quiet) = others.iter().find(|j| j.kind == Kind::Quiet) {
            return vec![Blocker { sid: Some(quiet.sid.clone()), what: Resource::Quiet, why: "needs a quiet machine".into() }];
        }
        if kind == Kind::Quiet {
            let mut busy: Vec<&str> = others.iter().filter(|j| j.kind != Kind::Emulator).map(|j| j.sid.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
            busy.sort_by(|a, b| by_time(&ends(a), &ends(b)));
            out.extend(busy.into_iter().map(|sid| Blocker { sid: Some(sid.into()), what: Resource::Quiet, why: "is busy".into() }));
        }

        if kind.uses() == Uses::Gpu {
            if machine.user.1 >= 35.0 {
                out.push(Blocker { sid: None, what: Resource::User, why: format!("The user's own {} uses the GPU", machine.user.0) });
            }
            let busy = shares(Part::Gpu);
            let total: f64 = busy.values().sum();
            if !busy.is_empty() && total + want.gpu > ctx.limits.gpu_load {
                out.push(Blocker {
                    sid: most(&busy, ""),
                    what: Resource::Gpu,
                    why: format!("uses the GPU ({total:.0}% are booked, this needs {:.0}%)", want.gpu),
                });
            }
        }
        if want.vram != 0.0 {
            if let Some(vram_total) = machine.vram_total {
                let measured = |sid: &str| using.get(sid).map_or(0.0, |u| u.vram);
                let sids: BTreeSet<&str> = using.keys().map(String::as_str).chain(self.jobs.iter().map(|j| j.sid.as_str())).collect();
                let held: BTreeMap<&str, f64> = sids
                    .into_iter()
                    .map(|sid| (sid, load(self.of(sid, &[]), ctx).vram.max(measured(sid))))
                    .filter(|(_, gb)| *gb >= 0.3)
                    .collect();
                let coming = sum_by(&held, |(sid, gb)| gb - measured(sid));
                let room = vram_total - machine.vram - coming - 0.5;
                // Alone it may always try.
                if let Some(top) = most(&held, me).filter(|_| want.vram > room) {
                    out.push(Blocker {
                        why: format!("holds {:.1} GB VRAM ({:.1} GB are free, this needs {:.1})", held[top.as_str()], room.max(0.0), want.vram),
                        sid: Some(top),
                        what: Resource::Vram,
                    });
                }
            }
        }

        let limit = self.limit(me, ctx);
        let jobs = once(self.jobs.iter().filter(|j| !(j.sid == me && j.is(Phase::Turn) && j.kind == kind)));
        let used: Vec<f64> = jobs.iter().map(|j| (ctx.used)(j)).collect();
        let booked: Vec<f64> = jobs.iter().zip(&used).map(|(j, used)| holds(j, ctx).ram.max(*used)).collect();
        // What the jobs did not take yet. A program outside of the cgroup cannot be measured; it
        // has everything after a while.
        let coming: f64 = jobs
            .iter()
            .enumerate()
            .map(|(i, j)| if j.inside() { booked[i] - used[i] } else if ctx.now - j.since < 120.0 { booked[i] } else { 0.0 })
            .sum();
        let mut room = machine.avail - ctx.limits.reserve_gb - coming;
        let mut need = want.ram;
        if req.inside() {
            let capped: Vec<usize> = (0..jobs.len()).filter(|i| jobs[*i].inside()).collect();
            // What stayed in the slice after its job.
            let daemons = (machine.jobs - sum_by(&capped, |i| used[*i])).max(0.0);
            room = room.min(limit - daemons - sum_by(&capped, |i| booked[*i]));
            need = need.min(limit - 1.0); // what once hit the cap may still try alone, the cap holds
        }
        // Pressure also counts a job that is held back by its own cap; it only matters while RAM is short.
        let short = machine.pressure > 10.0 && machine.avail < ctx.limits.reserve_gb * 2.0;
        if kind != Kind::Quiet && (room < need || short) {
            let sids: BTreeSet<&str> = using.keys().map(String::as_str).chain(jobs.iter().map(|j| j.sid.as_str())).filter(|sid| *sid != me).collect();
            let by: BTreeMap<&str, f64> = sids
                .into_iter()
                .map(|sid| {
                    let own = sum_by(0..jobs.len(), |i| if jobs[i].sid == sid { booked[i] } else { 0.0 });
                    (sid, own.max(using.get(sid).map_or(0.0, |u| u.ram)))
                })
                .collect();
            match most(&by, "").filter(|top| by[top.as_str()] >= 1.0) {
                Some(top) => out.push(Blocker {
                    why: format!("holds {:.1} GB RAM ({:.1} GB are free for jobs, this needs {need:.1})", by[top.as_str()], room.max(0.0)),
                    sid: Some(top),
                    what: Resource::Ram,
                }),
                None => out.push(Blocker { sid: None, what: Resource::Ram, why: format!("It needs {need:.1} GB RAM, {:.1} GB are free for jobs", room.max(0.0)) }),
            }
        }

        if kind != Kind::Quiet && !req.light {
            let busy = shares(Part::Cpu);
            let total: f64 = busy.values().sum();
            if !busy.is_empty() && total + want.cpu > ctx.threads() + ctx.limits.spare_threads {
                let why = format!("uses the CPU ({total:.0} of {:.0} threads are booked, this needs {:.0})", ctx.threads(), want.cpu);
                // First the one to wait for: builds end by themselves, a game may run on for long.
                let games: BTreeSet<&str> = others.iter().filter(|j| !j.kind.flexible()).map(|j| j.sid.as_str()).collect();
                let mut order: Vec<&str> = busy.keys().copied().collect();
                order.sort_by(|a, b| {
                    let key = |sid: &str| (games.contains(sid) || self.of(sid, &[]).is_empty(), ends(sid));
                    let (ka, kb) = (key(a), key(b));
                    ka.0.cmp(&kb.0).then(by_time(&ka.1, &kb.1))
                });
                out.extend(order.into_iter().map(|sid| Blocker { sid: Some(sid.into()), what: Resource::Cpu, why: why.clone() }));
            }
        }

        let turn = self.of(me, &[Phase::Turn]).iter().any(|j| j.kind == kind);
        // A session whose game runs: the game only ends when its next steps can run.
        let playing = self.of(me, &[Phase::Running]).iter().any(|j| !j.kind.flexible());
        if !(req.light || turn || playing) {
            for q in &self.queue {
                if q.sid != me && q.since < req.asked && q.pid.is_some() && !allowed.contains_key(q.sid.as_str()) && self.overtakes(req, q, using, machine, ctx) {
                    out.push(Blocker { sid: Some(q.sid.clone()), what: Resource::Queue, why: format!("has waited longer, for {}", q.what) });
                    break;
                }
            }
        }
        out
    }

    /// Gives each session that builds or tests its part of the CPU threads the other jobs leave.
    pub fn divide(&mut self, ctx: &Ctx) {
        let threads = ctx.order.len();
        let hosts: BTreeSet<String> = self.jobs.iter().filter(|j| j.kind == Kind::Quiet).map(|j| j.sid.clone()).collect();
        let going: Vec<usize> = (0..self.jobs.len()).filter(|i| !self.jobs[*i].is(Phase::Turn) && (!hosts.is_empty() || !self.jobs[*i].light)).collect();
        let mut building: Vec<usize> = going.iter().copied().filter(|i| self.jobs[*i].kind.flexible() && !self.jobs[*i].is(Phase::Claim)).collect();
        building.sort_by(|a, b| self.jobs[*a].since.partial_cmp(&self.jobs[*b].since).unwrap_or(std::cmp::Ordering::Equal));
        let mut sids: Vec<String> = Vec::new();
        for i in &building {
            if !sids.contains(&self.jobs[*i].sid) {
                sids.push(self.jobs[*i].sid.clone());
            }
        }
        let rest = load(going.iter().map(|i| &self.jobs[*i]).filter(|j| !j.kind.flexible()), ctx).cpu;
        let mut order: Vec<usize> = ctx.order.to_vec();
        let mut parts: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let sorted = |threads: &[usize]| {
            let mut threads = threads.to_vec();
            threads.sort_unstable();
            threads
        };
        if !hosts.is_empty() {
            // One that measures said yes to the others: they get what they asked for and no more.
            for sid in sids.iter().filter(|sid| !hosts.contains(*sid)) {
                let size = building.iter().filter(|i| self.jobs[**i].sid == *sid).map(|i| holds(&self.jobs[*i], ctx).cpu).fold(0.0, f64::max).ceil() as usize;
                let cut = order.len().saturating_sub(size.max(1));
                parts.insert(sid.clone(), sorted(&order[cut..]));
                if cut > 0 {
                    order.truncate(cut);
                }
            }
        } else if sids.len() > 1 || !sids.is_empty() && rest >= 1.0 {
            let least = ctx.limits.build_threads * sids.len() as f64;
            let free = (threads as f64).min((threads as f64 - round_even(rest)).max(least)).max(0.0) as usize;
            order.drain(..threads - free.min(threads));
            // What never used more than two threads gets two, the others share the rest.
            let mut wide: Vec<&String> =
                sids.iter().filter(|sid| building.iter().any(|i| self.jobs[*i].sid == **sid && (!self.jobs[*i].known || self.jobs[*i].take.cpu > 2.0))).collect();
            if wide.is_empty() {
                wide = sids.iter().collect();
            }
            let rest = free as i64 - 2 * (sids.len() - wide.len()) as i64;
            let count = wide.len() as i64;
            let mut begin = 0usize;
            for sid in &sids {
                let size = match wide.iter().position(|w| *w == sid) {
                    Some(i) => (rest * (i as i64 + 1)).div_euclid(count) - (rest * i as i64).div_euclid(count),
                    None => 2,
                }
                .max(0) as usize;
                let (from, to) = (begin.min(order.len()), (begin + size).min(order.len()));
                parts.insert(sid.clone(), sorted(&order[from..to]));
                begin += size;
            }
        }
        for (i, job) in self.jobs.iter_mut().enumerate() {
            job.cpus = if building.contains(&i) { parts.get(&job.sid).cloned() } else { None };
        }
    }

    /// Notes the answer of one session to the question of another. `yes`: run it beside mine, or
    /// mine is stopped. Otherwise `minutes` is how long it still needs.
    pub fn answer(&mut self, by: &str, to: &str, yes: bool, minutes: Option<f64>, ctx: &Ctx) {
        self.asked.remove(&format!("{to}>{by}"));
        if yes {
            // The job it asked about is the one it asked for last.
            let wanted = self.queue.iter().filter(|q| q.sid == to).fold(None, |best: Option<&Job>, q| match best {
                Some(b) if b.asked >= q.asked => Some(b),
                _ => Some(q),
            });
            if let Some(wanted) = wanted {
                let uses = wanted.kind.uses();
                let permit = Permit { by: by.into(), to: to.into(), uses: Some(uses), take: Some(holds(wanted, ctx)), at: ctx.now, until: ctx.now + 1200.0, ..Default::default() };
                self.permits.retain(|p| !(p.by == by && p.to == to && p.uses == Some(uses)));
                self.permits.push(permit);
            }
        } else if let Some(minutes) = minutes {
            self.said.insert(by.to_string(), ctx.now + 60.0 * minutes);
        }
    }
}
