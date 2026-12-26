//! The limits. They are derived from the computer; a TOML file overrides single ones.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::{Kind, Take};

/// The config file as it is written. Everything is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct File {
    pub reserve_gb: Option<f64>,
    pub jobs_gb: Option<f64>,
    pub more_keeps_gb: Option<f64>,
    pub build_threads: Option<f64>,
    pub spare_threads: Option<f64>,
    pub gpu_load: Option<f64>,
    pub light_seconds: Option<f64>,
    /// The card that is booked, e.g. `card1`.
    pub gpu: Option<String>,
    /// kind = [GB RAM, CPU threads, GPU percent, GB VRAM] of a job that was never measured.
    pub guess: BTreeMap<String, [f64; 4]>,
    pub commands: Vec<Rule>,
    /// For tests: measurements that are not taken from the computer.
    pub fake: Fake,
}

/// A program the hook does not know: a pattern on `directory command` and the kind it is.
#[derive(Debug, Deserialize)]
pub struct Rule {
    pub pattern: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Fake {
    pub avail_gb: Option<f64>,
    pub pressure: Option<f64>,
    pub vram_gb: Option<f64>,
    pub user_gpu: Option<f64>,
}

impl File {
    /// The file, and what is wrong with it. A missing or broken file gives the defaults: a
    /// config error must never stop a session.
    pub fn load(path: &Path) -> (File, Vec<String>) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (File::default(), Vec::new()),
            Err(err) => return (File::default(), vec![format!("{}: {err}", path.display())]),
        };
        match toml::from_str::<File>(&text) {
            Ok(file) => {
                let problems = file.problems();
                (file, problems)
            }
            Err(err) => (File::default(), vec![format!("{}: {}", path.display(), err.message())]),
        }
    }

    fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for kind in self.guess.keys() {
            if Kind::parse(kind).is_none() {
                out.push(format!("guess.{kind}: no such kind"));
            }
        }
        for rule in &self.commands {
            if Kind::parse(&rule.kind).is_none_or(|k| k == Kind::Quiet) {
                out.push(format!("commands: `{}` is no kind of job", rule.kind));
            }
            if let Err(err) = regex_lite::Regex::new(&rule.pattern) {
                out.push(format!("commands: pattern `{}`: {err}", rule.pattern));
            }
        }
        out
    }

    /// The patterns for programs the hook does not know, without the broken ones.
    pub fn rules(&self) -> Vec<(regex_lite::Regex, Kind)> {
        self.commands
            .iter()
            .filter_map(|rule| {
                let kind = Kind::parse(&rule.kind).filter(|k| *k != Kind::Quiet)?;
                Some((regex_lite::Regex::new(&rule.pattern).ok()?, kind))
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// GB of RAM that stay free for the desktop.
    pub reserve_gb: f64,
    /// GB of RAM all jobs together may take: the cap of the slice.
    pub jobs_gb: f64,
    /// GB of RAM that stay free when the user allowed more than the cap.
    pub more_keeps_gb: f64,
    /// CPU threads the builds and tests of a session get at least; with less they do not start.
    pub build_threads: f64,
    /// Threads that may be booked beyond the real ones: no job uses its share all the time.
    pub spare_threads: f64,
    /// GPU percent that may be booked: two heavy games do not fit, a light program beside one does.
    pub gpu_load: f64,
    /// Jobs that usually take less never wait for CPU threads.
    pub light_seconds: f64,
    guess: [Take; 6],
}

const GUESS: [(Kind, Take); 6] = [
    (Kind::Build, Take::new(3.0, 4.0, 0.0, 0.0)),
    (Kind::Test, Take::new(2.5, 4.0, 0.0, 0.0)),
    (Kind::Game, Take::new(4.0, 6.0, 60.0, 3.0)),
    (Kind::Gpu, Take::new(8.0, 2.0, 100.0, 8.0)),
    (Kind::Emulator, Take::new(4.0, 2.0, 10.0, 0.5)),
    (Kind::Quiet, Take::new(0.0, 0.0, 0.0, 0.0)),
];

impl Limits {
    /// The limits for a computer with this many CPU threads and GB of RAM.
    pub fn new(file: &File, threads: usize, ram_total: f64) -> Limits {
        let threads = threads.max(1) as f64;
        let positive = |value: Option<f64>, default: f64| value.filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(default);
        let reserve_gb = positive(file.reserve_gb, (ram_total * 0.1).round().max(2.0));
        let mut guess = [Take::default(); 6];
        for (kind, take) in GUESS {
            guess[kind as usize] = take;
        }
        for (name, [ram, cpu, gpu, vram]) in &file.guess {
            if let Some(kind) = Kind::parse(name) {
                guess[kind as usize] = Take::new(*ram, *cpu, *gpu, *vram);
            }
        }
        Limits {
            reserve_gb,
            jobs_gb: positive(file.jobs_gb, (ram_total * 0.45).round()).max(1.0),
            more_keeps_gb: positive(file.more_keeps_gb, reserve_gb + 1.0),
            build_threads: positive(file.build_threads, (threads / 4.0).floor().clamp(2.0, 4.0)).clamp(1.0, threads),
            spare_threads: positive(file.spare_threads, (threads / 8.0).floor()),
            gpu_load: positive(file.gpu_load, 130.0),
            light_seconds: positive(file.light_seconds, 15.0),
            guess,
        }
    }

    pub fn guess(&self, kind: Kind) -> Take {
        self.guess[kind as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_computer() {
        let l = Limits::new(&File::default(), 16, 31.26);
        assert_eq!((l.jobs_gb, l.reserve_gb, l.more_keeps_gb, l.build_threads, l.spare_threads), (14.0, 3.0, 4.0, 4.0, 2.0));
        assert_eq!((l.gpu_load, l.light_seconds), (130.0, 15.0));
        assert_eq!(l.guess(Kind::Game), Take::new(4.0, 6.0, 60.0, 3.0));
        let l = Limits::new(&File::default(), 4, 7.6);
        assert_eq!((l.jobs_gb, l.reserve_gb, l.more_keeps_gb, l.build_threads, l.spare_threads), (3.0, 2.0, 3.0, 2.0, 0.0));
        let l = Limits::new(&File::default(), 64, 125.5);
        assert_eq!((l.jobs_gb, l.reserve_gb, l.build_threads, l.spare_threads), (56.0, 13.0, 4.0, 8.0));
        assert_eq!(Limits::new(&File::default(), 1, 2.0).build_threads, 1.0);
    }

    #[test]
    fn a_file_overrides_single_limits() {
        let file: File = toml::from_str(
            "jobs_gb = 20\ngpu = \"card0\"\n[guess]\nbuild = [1, 2, 0, 0]\n[[commands]]\npattern = \"my-sim\"\nkind = \"gpu\"\n\
             [[commands]]\npattern = \"(\"\nkind = \"game\"\n[[commands]]\npattern = \"x\"\nkind = \"quiet\"\n",
        )
        .unwrap();
        let l = Limits::new(&file, 16, 31.26);
        assert_eq!((l.jobs_gb, l.reserve_gb), (20.0, 3.0));
        assert_eq!(l.guess(Kind::Build), Take::new(1.0, 2.0, 0.0, 0.0));
        assert_eq!(l.guess(Kind::Test), Take::new(2.5, 4.0, 0.0, 0.0));
        let rules = file.rules();
        assert_eq!(rules.len(), 1, "broken patterns and kinds are left out");
        assert!(rules[0].0.is_match("/work/x my-sim --fast") && rules[0].1 == Kind::Gpu);
        assert_eq!(file.problems().len(), 2);
    }

    #[test]
    fn a_broken_or_missing_file_gives_the_defaults() {
        let dir = std::env::temp_dir().join(format!("cc-hw-test-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, problems) = File::load(&dir.join("none.toml"));
        assert!(problems.is_empty() && file.jobs_gb.is_none());
        std::fs::write(dir.join("bad.toml"), "jobs_gb = [").unwrap();
        let (file, problems) = File::load(&dir.join("bad.toml"));
        assert!(problems.len() == 1 && file.jobs_gb.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
