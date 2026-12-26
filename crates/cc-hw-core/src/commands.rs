//! The commands sessions and the user run.

use std::time::Duration;

use crate::decide::load;
use crate::measure::sample;
use crate::runtime::Rt;
use crate::sessions;
use crate::text::describe;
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
