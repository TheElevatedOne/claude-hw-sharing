//! The commands sessions and the user run.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::Kind;
use crate::decide::{Ctx, load, request};
use crate::history::History;
use crate::measure::sample;
use crate::runtime::{Rt, Watch};
use crate::sessions::{self, Session};
use crate::state::{Job, More, Phase, State};
use crate::text::{ME, describe, refusal};
use crate::util::{ago, clock, read};

/// How long a command waits for the state when another process holds it.
pub const PATIENCE: Duration = Duration::from_secs(5);

/// Free RAM, load, GPU, what is booked, which session runs what, who waits.
pub fn status(rt: &Rt) -> anyhow::Result<String> {
    let live = sessions::live(&rt.paths.claude);
    let (using, m) = sample(rt, &live, 0.5, false);
    let st = rt.open(PATIENCE)?;
    let ctx = rt.ctx();
    let threads = rt.cpu.threads();
    let mut lines = Vec::new();

    let mut first = format!("RAM {:.1} of {:.0} GB free", m.avail, m.total);
    first += &match m.cap {
        Some(cap) => format!(", jobs {:.1} of {cap:.0} GB", m.jobs),
        None => ", no RAM cap".to_string(),
    };
    first += &format!(", load {} of {threads}", read(rt.paths.proc.join("loadavg")).split(' ').next().unwrap_or("?"));
    if rt.gpu.is_some() {
        first += &format!(", GPU {:.0}%", m.gpu);
        if let Some(total) = m.vram_total {
            first += &format!(", VRAM {:.1} of {total:.0} GB", m.vram);
        }
    }
    lines.push(first);

    if !st.jobs.is_empty() {
        let total = load(&st.jobs, &ctx);
        let mut booked = format!("Booked: {:.1} GB RAM, {:.0} of {threads} CPU threads", total.ram, total.cpu);
        if rt.gpu.is_some() {
            booked += &format!(", GPU {:.0}%, {:.1} GB VRAM", total.gpu, total.vram);
        }
        lines.push(booked);
    }
    if let Some(more) = st.more.as_ref().filter(|m| m.granted) {
        lines.push(format!("{} may use {:.0} GB for jobs until {}", more.name, more.gb, clock(more.until)));
    }
    let mut order: Vec<&String> = live.keys().collect();
    order.sort_by(|a, b| using[*b].cores.partial_cmp(&using[*a].cores).unwrap_or(std::cmp::Ordering::Equal));
    for sid in order {
        let (s, u) = (&live[sid], &using[sid]);
        let jobs = st.of(sid, &[]);
        let name: String = s.name.chars().take(26).collect();
        if jobs.is_empty() && u.cores < 0.5 && u.ram < 0.5 && u.gpu < 3.0 {
            lines.push(format!("{name:26} nothing"));
            continue;
        }
        let what = if jobs.is_empty() && u.what.is_empty() {
            String::new()
        } else {
            let part = jobs.iter().find_map(|j| j.cpus.as_ref().map(|c| format!(" on {} threads", c.len()))).unwrap_or_default();
            describe(&st, sid, &using, &ctx) + &part
        };
        lines.push(format!("{name:26} {:4.1} cores {:4.1} GB  GPU {:3.0}%  {what}", u.cores, u.ram, u.gpu).trim_end().to_string());
    }
    for job in st.jobs.iter().filter(|j| !live.contains_key(&j.sid)) {
        let name: String = job.name.chars().take(26).collect();
        lines.push(format!("{name:26} closed, but still runs {}", job.what));
    }
    for q in &st.queue {
        lines.push(format!("waiting: {} for {}, since {}", q.name, q.what, ago(ctx.now - q.since)));
    }
    st.save(rt)?;
    Ok(lines.join("\n"))
}

/// What a command has to say, and whether it did what was asked.
pub struct Outcome {
    pub text: String,
    pub ok: bool,
}

fn yes(text: impl Into<String>) -> anyhow::Result<Outcome> {
    Ok(Outcome { text: text.into(), ok: true })
}

fn no(text: impl Into<String>) -> anyhow::Result<Outcome> {
    Ok(Outcome { text: text.into(), ok: false })
}

/// The session a command is run in, by the id Claude Code puts into the environment of its shells.
fn caller(live: &BTreeMap<String, Session>) -> anyhow::Result<String> {
    let sid = std::env::var(crate::follow::SESSION_ID.trim_end_matches('=')).unwrap_or_default();
    if !live.contains_key(&sid) {
        anyhow::bail!("this only works inside a Claude Code session");
    }
    Ok(sid)
}

/// Books what was announced with `claim` or `quiet`.
fn announce(st: &mut State, req: &Job, ctx: &Ctx) -> String {
    let until = ctx.now + 60.0 * req.minutes.unwrap_or(2.0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    st.jobs.push(Job { state: Some(Phase::Claim), since: ctx.now, until, id: format!("claim-{nanos}"), pid: None, ..req.clone() });
    format!("HW: {} until {}. Run `{ME} done` as soon as you are finished.", if req.kind == Kind::Quiet { "quiet" } else { "yours" }, clock(until))
}

/// Blocks until the refused job can start, then keeps the place free for 3 minutes.
pub fn wait(rt: &Rt) -> anyhow::Result<Outcome> {
    let me = caller(&sessions::live(&rt.paths.claude))?;
    let pid = std::process::id() as i32;
    let req = {
        let mut st = rt.open(PATIENCE)?;
        let Some(mine) = st.queue.iter_mut().rev().find(|q| q.sid == me) else {
            return yes("HW: nothing of yours was refused, just start it.");
        };
        mine.pid = Some(pid);
        let req = mine.clone();
        st.save(rt)?;
        req
    };
    let watch = Watch::new(&rt.paths.run);
    loop {
        let live = sessions::live(&rt.paths.claude);
        let (using, machine) = sample(rt, &live, 0.2, req.kind.uses() == crate::Uses::Gpu);
        let mut st = rt.open(PATIENCE)?;
        let ctx = rt.ctx();
        if !st.queue.iter().any(|q| q.sid == me && q.pid == Some(pid)) {
            return yes("HW: no longer waiting (started, given up, or two hours are over).");
        }
        if st.blockers(&req, &using, &machine, &ctx).is_empty() {
            st.queue.retain(|q| q.pid != Some(pid));
            let text = if req.kind == Kind::Quiet {
                announce(&mut st, &req, &ctx)
            } else {
                let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
                st.jobs.push(Job { state: Some(Phase::Turn), since: ctx.now, until: ctx.now + 180.0, id: format!("turn-{nanos}"), pid: None, ..req.clone() });
                format!("HW: your turn, start it within 3 minutes: {}", req.what)
            };
            st.save(rt)?;
            return yes(text);
        }
        st.save(rt)?;
        // Until a job starts or ends, or a moment for the RAM to change.
        match &watch {
            Some(watch) => {
                watch.drain();
                watch.wait(Duration::from_secs(3));
            }
            None => std::thread::sleep(Duration::from_secs(3)),
        }
    }
}

/// Announces a job the hook cannot see, or a quiet machine for measuring.
pub fn claim(rt: &Rt, kind: Kind, minutes: u32, what: &str, ram: Option<f64>) -> anyhow::Result<Outcome> {
    let live = sessions::live(&rt.paths.claude);
    let me = caller(&live)?;
    let label: String = what.chars().take(70).collect();
    let mut req = request(&me, live[&me].pid, &live[&me].name, kind, &label, None, &History::default(), &rt.ctx());
    req.light = false;
    req.minutes = Some(minutes.min(if kind == Kind::Quiet { 20 } else { 120 }) as f64);
    if let Some(ram) = ram {
        req.take.ram = ram;
    }
    let (using, machine) = sample(rt, &live, 0.2, kind.uses() == crate::Uses::Gpu);
    let mut st = rt.open(PATIENCE)?;
    let ctx = rt.ctx();
    if let Some(waiting) = st.queue.iter().find(|q| q.sid == me && q.kind == kind) {
        req.since = waiting.since;
        req.asked = waiting.since;
    }
    let found = st.blockers(&req, &using, &machine, &ctx);
    st.queue.retain(|q| q.sid != me || q.kind != kind);
    if found.is_empty() {
        let text = announce(&mut st, &req, &ctx);
        st.save(rt)?;
        return yes(text);
    }
    st.queue.push(req.clone());
    let text = refusal(&st, &req, &live, &using, &machine, &found, false, &ctx);
    st.save(rt)?;
    no(text)
}

/// Asks for more RAM than the cap, for a session that runs alone. The session then asks the
/// user; the hook after that question sets the cap.
pub fn more(rt: &Rt, gb: f64, minutes: u32, why: &str) -> anyhow::Result<Outcome> {
    let live = sessions::live(&rt.paths.claude);
    let me = caller(&live)?;
    if rt.slice.is_none() {
        return no("HW: there is no RAM cap on this computer; jobs may take what is free.");
    }
    let (using, machine) = sample(rt, &live, 0.2, false);
    let mut st = rt.open(PATIENCE)?;
    let ctx = rt.ctx();
    if let Some(granted) = st.more.as_ref().filter(|m| m.granted) {
        return no(format!("HW: {} has {:.0} GB until {}.", granted.name, granted.gb, clock(granted.until)));
    }
    let others: std::collections::BTreeSet<&str> = live.keys().map(String::as_str).chain(st.jobs.iter().map(|j| j.sid.as_str())).filter(|sid| *sid != me).collect();
    let busy = others.into_iter().find(|sid| st.of(sid, &[]).iter().any(|j| !j.light) || using.get(*sid).is_some_and(|u| u.ram >= 1.0));
    if let Some(sid) = busy {
        let name = live.get(sid).map_or("A closed session", |s| s.name.as_str());
        return no(format!("HW: not now, you are not alone. {name} runs {}.", describe(&st, sid, &using, &ctx)));
    }
    let most = (machine.avail + machine.jobs - rt.limits.more_keeps_gb).floor();
    let (gb, minutes) = (gb.floor().min(most), minutes.min(240));
    if gb <= rt.limits.jobs_gb {
        return no(format!(
            "HW: no, only {most:.0} GB could be given now ({:.0} GB stay free for the computer), and jobs may take {:.0} GB anyway.",
            rt.limits.more_keeps_gb, rt.limits.jobs_gb
        ));
    }
    let name = live[&me].name.clone();
    st.more = Some(More { sid: me.clone(), session_pid: live[&me].pid, name: name.clone(), gb, minutes: minutes as f64, ..Default::default() });
    st.save(rt)?;
    yes(format!(
        "HW: ask the user now with AskUserQuestion, one question with this text:\nHW: May {name} use up to {gb:.0} of {:.0} GB RAM for {minutes} minutes? {}. \
         No other session runs jobs, and {:.0} GB stay free.\nHeader: RAM. Options: \"Yes\" and \"No\". A yes takes effect by itself. Meanwhile do work that needs no job.",
        machine.total,
        why.trim_end_matches('.'),
        machine.avail + machine.jobs - gb
    ))
}

/// Gives back quiet, claims and the place in the queue; with `ram` the extra RAM.
pub fn done(rt: &Rt, ram: bool) -> anyhow::Result<Outcome> {
    let me = caller(&sessions::live(&rt.paths.claude))?;
    let mut st = rt.open(PATIENCE)?;
    if ram {
        if st.more.as_ref().is_some_and(|m| m.sid == me) {
            st.more = None;
            rt.settle_cap(&st);
        }
        st.save(rt)?;
        return yes("HW: extra RAM given back.");
    }
    st.jobs.retain(|j| j.sid != me || !(j.is(Phase::Claim) || j.is(Phase::Turn)));
    st.queue.retain(|q| q.sid != me);
    st.said.remove(&me);
    st.save(rt)?;
    yes("HW: released.")
}
