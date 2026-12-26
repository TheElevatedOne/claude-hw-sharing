//! `cc-hw doctor`: what the computer has and whether everything cc-hw needs is there.

use crate::config::{File, Limits};
use crate::gpu::Gpu;
use crate::machine;
use crate::paths::Paths;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// It works, with less.
    Warn,
    /// It does not work.
    Fail,
    /// A fact, nothing to check.
    Info,
}

pub struct Check {
    pub level: Level,
    pub text: String,
}

fn check(level: Level, text: impl Into<String>) -> Check {
    Check { level, text: text.into() }
}

fn amount(value: f64) -> String {
    if value.fract() == 0.0 { format!("{value:.0}") } else { format!("{value:.1}") }
}

pub fn run(paths: &Paths) -> Vec<Check> {
    let mut out = Vec::new();

    let cpu = machine::cpu(&paths.sys);
    let groups: Vec<String> =
        cpu.cores.iter().map(|core| core.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(",")).collect();
    let paired = cpu.cores.iter().filter(|core| core.len() > 1).count();
    let shape = if paired == 0 {
        format!("{} cores", cpu.cores.len())
    } else if paired == cpu.cores.len() {
        format!("{} pairs", cpu.cores.len())
    } else {
        format!("{} cores, {paired} of them with two threads", cpu.cores.len())
    };
    out.push(check(Level::Ok, format!("CPU: {} threads in {shape} ({})", cpu.threads(), groups.join(" "))));

    let ram = machine::ram_total(&paths.proc);
    out.push(check(if ram > 0.0 { Level::Ok } else { Level::Fail }, format!("RAM: {ram:.0} GB")));

    let (file, problems) = File::load(&paths.config);
    match Gpu::detect(&paths.sys, &paths.proc, file.gpu.as_deref()) {
        None => out.push(check(Level::Info, "GPU: none, GPU time and VRAM are not booked")),
        Some(gpu) => {
            let vram = match gpu.vram_total() {
                Some(gb) => format!("{gb:.0} GB VRAM"),
                None => "no VRAM of its own, VRAM is not booked".into(),
            };
            let text = format!("GPU: {}, {} ({}), {vram}", gpu.card.name, gpu.card.vendor.name(), gpu.card.driver);
            if gpu.per_program() {
                let load = if gpu.busy().is_some() { "its load and " } else { "" };
                out.push(check(Level::Ok, format!("{text}; {load}the use of single programs can be read")));
            } else {
                out.push(check(Level::Warn, format!("{text}; this driver does not tell what single programs use, GPU jobs are booked by guess")));
            }
            if let Some(wanted) = &file.gpu {
                if *wanted != gpu.card.name {
                    out.push(check(Level::Warn, format!("config: there is no GPU `{wanted}`")));
                }
            }
        }
    }

    let groups = machine::cgroups(paths);
    if groups.full() {
        let weight = if groups.cpu { "" } else { "; the cpu controller is not delegated, so jobs get no CPU weight" };
        out.push(check(
            if groups.cpu { Level::Ok } else { Level::Warn },
            format!("cgroup v2 and a systemd user session with the memory controller: every job gets a cgroup, all jobs together a RAM cap{weight}"),
        ));
    } else {
        for missing in groups.missing() {
            out.push(check(Level::Warn, missing));
        }
        out.push(check(Level::Warn, "bookings only: jobs are booked and share the CPU threads, but there is no RAM cap and their RAM is not measured"));
    }

    let limits = Limits::new(&file, cpu.threads(), ram);
    out.push(check(
        Level::Info,
        format!(
            "limits: jobs get {} GB RAM together, {} GB stay free, builds get at least {} threads, {} threads may be booked beyond the real ones",
            amount(limits.jobs_gb),
            amount(limits.reserve_gb),
            amount(limits.build_threads),
            amount(limits.spare_threads)
        ),
    ));
    let there = if paths.config.is_file() { "" } else { " (not there, defaults)" };
    out.push(check(Level::Info, format!("config: {}{there}", paths.config.display())));
    for problem in problems {
        out.push(check(Level::Warn, format!("config: {problem}")));
    }
    out
}
