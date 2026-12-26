//! What sessions are told: the rules, what another session runs, and the refusal with the
//! question to send to the session in the way.

use std::collections::BTreeMap;

use crate::decide::{Blocker, Ctx, Resource, holds};
use crate::measure::{Machine, Use};
use crate::sessions::Session;
use crate::state::{Job, Phase, State};
use crate::util::{ago, clock};
use crate::{Kind, Uses};

/// The name sessions call the program by.
pub const ME: &str = "cc-hw";

/// The most important rules. Every session gets them once, with its first job.
pub fn rules() -> String {
    format!(
        "HW: all sessions share this computer, and jobs run side by side while RAM, CPU and GPU last. Build with \
         `-j$(nproc)`, never a fixed number: nproc knows your share. If a session asks you `HW? ...`, answer at once \
         with SendMessage: `HW: yes`, `HW: wait <minutes>` or `HW: free`. Stop games, emulators and servers as soon as \
         their test is over. Before measuring performance run `{ME} quiet <minutes> \"<what>\"`, afterwards `{ME} done`."
    )
}

/// What a session runs, e.g. `rig.sh start, for 4 min (usually 9 min)`.
pub fn describe(st: &State, sid: &str, using: &BTreeMap<String, Use>, ctx: &Ctx) -> String {
    let mut jobs = st.of(sid, &[Phase::Running, Phase::Granted, Phase::Claim]);
    jobs.sort_by(|a, b| a.light.cmp(&b.light).then(a.since.partial_cmp(&b.since).unwrap_or(std::cmp::Ordering::Equal)));
    let mut text = if let Some(job) = jobs.first() {
        let mut text = format!("{}, for {}", job.what, ago(ctx.now - job.since));
        if job.is(Phase::Claim) {
            text += &format!(", until {}", clock(job.until));
        } else if let Some(usual) = job.usual.filter(|u| *u != 0.0) {
            text += &format!(" (usually {})", ago(usual));
        }
        if jobs.len() > 1 {
            text += &format!(", and {} more", jobs.len() - 1);
        }
        text
    } else if let Some(turn) = st.of(sid, &[Phase::Turn]).first() {
        format!("about to start {}", turn.what)
    } else {
        using.get(sid).map(|u| u.what.clone()).filter(|w| !w.is_empty()).unwrap_or_else(|| "something it did not announce".into())
    };
    if let Some(until) = st.said.get(sid) {
        text += &format!("; it said {} more", ago(until - ctx.now));
    }
    text
}

/// What a job takes, in words.
pub fn wants(req: &Job, exactly: bool, ctx: &Ctx) -> String {
    if req.kind == Kind::Quiet {
        return "a quiet machine, nobody else running jobs".into();
    }
    let take = holds(req, ctx);
    let more = if req.kind.uses() == Uses::Cpu && !exactly { " or more" } else { "" };
    let mut text = format!("{:.1} GB RAM, {:.0} CPU threads{more}", take.ram, take.cpu);
    if take.gpu >= 5.0 {
        text += &format!(", {:.0}% of the GPU and {:.1} GB VRAM", take.gpu, take.vram);
    }
    text
}

/// The text a session gets instead of its job: who is in the way, and whom to ask with which words.
#[allow(clippy::too_many_arguments)]
pub fn refusal(
    st: &State,
    req: &Job,
    live: &BTreeMap<String, Session>,
    using: &BTreeMap<String, Use>,
    machine: &Machine,
    found: &[Blocker],
    subagent: bool,
    ctx: &Ctx,
) -> String {
    let me = req.sid.as_str();
    let Some(first) = found.first() else { return String::new() };
    let mine = live.get(me);
    let my_name = mine.map_or(req.name.as_str(), |s| s.name.as_str());
    let (mut lines, mut steps) = (Vec::new(), Vec::new());
    let mut ask = None;
    match first.sid.as_deref().and_then(|sid| live.get(sid).map(|s| (sid, s))) {
        None => {
            // The user, the computer, or a session that is closed while its job still runs.
            let name = match &first.sid {
                None => String::new(),
                Some(sid) => st.of(sid, &[]).first().map_or("A closed session", |j| j.name.as_str()).to_string() + " ",
            };
            lines.push(format!("HW BUSY, not started. {name}{}.", first.why));
        }
        Some((_, other)) if first.what == Resource::Queue => lines.push(format!("HW BUSY, not started. {} {}.", other.name, first.why)),
        Some((sid, other)) => {
            lines.push(format!("HW BUSY, not started. {} {}: {}.", other.name, first.why, describe(st, sid, using, ctx)));
            // Builds and tests end by themselves. A game, an emulator or a daemon may only have been forgotten.
            let theirs = st.of(sid, &[]);
            let ends = !theirs.is_empty() && theirs.iter().all(|j| j.kind.flexible());
            if ends {
                lines.push(format!("Room is expected in about {}.", ago(st.free_in(req, using, machine, ctx).max(5.0))));
            }
            // Claude Code holds messages between a session that bypasses permissions and one that does not.
            if !ends && !subagent && mine.is_some_and(|m| m.bypass == other.bypass) {
                ask = Some((sid, other));
            }
        }
    }
    if let Some((sid, other)) = ask {
        match st.asked.get(&format!("{me}>{sid}")) {
            Some(at) => lines.push(format!("You asked it {} ago; its answer comes by itself.", ago(ctx.now - at))),
            None => {
                let usual = req.usual.filter(|u| *u != 0.0).map(|u| format!("; usually {}", ago(u))).unwrap_or_default();
                steps.push(format!(
                    "SendMessage to \"{}\" with this text:\nHW? {my_name} wants to run {} ({}{usual}). You run {}. Answer me with SendMessage, first \
                     line `HW: yes` (run it beside yours), `HW: wait <minutes>` or `HW: free` (you stopped yours).",
                    other.name,
                    req.what,
                    wants(req, first.what == Resource::Quiet, ctx),
                    describe(st, sid, using, ctx)
                ));
            }
        }
    }
    if !st.queue.iter().any(|q| q.sid == me && q.pid.is_some()) {
        let how = if subagent { "in the foreground, timeout 600000" } else { "with run_in_background" };
        steps.push(format!("Run `{ME} wait` {how}; it ends when it is your turn."));
    }
    lines.extend(steps.iter().enumerate().map(|(i, step)| format!("{}. {step}", i + 1)));
    lines.push("Until then do work that needs no build, test or game, or end your turn. Do not retry before.".into());
    if first.sid.is_none() && first.what == Resource::Ram && ctx.capped && st.limit(me, ctx) <= ctx.limits.jobs_gb {
        lines.push(format!(
            "Jobs get {:.0} GB together. If it cannot do with less and no other session runs jobs: `{ME} more <GB> <minutes> \"why\"`, then the user is asked for more.",
            ctx.limits.jobs_gb
        ));
    }
    if let Some(own) = using.get(me) {
        if first.what == Resource::Ram && own.ram >= 1.0 && own.cores < 1.0 {
            lines.push(format!("You hold {:.1} GB yourself ({}): stop it if you do not need it.", own.ram, own.what));
        }
    }
    lines.join("\n")
}
