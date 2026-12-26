//! Claude Code sessions share the RAM, CPU threads and GPU of one computer.
//!
//! A hook sees every shell command of every session before it runs. A command that builds, tests,
//! starts a game, an emulator or a GPU program is a job: it books RAM, CPU threads, GPU time and
//! VRAM, as much as its last runs took. Jobs of all sessions run side by side while the bookings
//! fit; what does not fit waits.

pub mod classify;
pub mod commands;
pub mod config;
pub mod decide;
pub mod doctor;
pub mod follow;
pub mod gpu;
pub mod history;
pub mod hook;
pub mod install;
pub mod machine;
pub mod measure;
pub mod paths;
pub mod post;
pub mod proc;
pub mod runtime;
pub mod sessions;
pub mod shell;
pub mod state;
pub mod systemd;
pub mod text;
pub mod util;

use serde::{Deserialize, Serialize};

/// What a job is. The kind decides the guess for a job that was never measured and what it
/// mostly uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Build,
    Test,
    Game,
    Gpu,
    Emulator,
    Quiet,
}

impl Default for Kind {
    fn default() -> Kind {
        Kind::Build
    }
}

impl Kind {
    pub const ALL: [Kind; 6] =
        [Kind::Build, Kind::Test, Kind::Game, Kind::Gpu, Kind::Emulator, Kind::Quiet];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Build => "build",
            Kind::Test => "test",
            Kind::Game => "game",
            Kind::Gpu => "gpu",
            Kind::Emulator => "emulator",
            Kind::Quiet => "quiet",
        }
    }

    pub fn parse(text: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == text)
    }
}

/// What a kind of job mostly uses. A yes of another session covers jobs with the same use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Uses {
    Cpu,
    Gpu,
    Ram,
    All,
}

impl Kind {
    pub fn uses(self) -> Uses {
        match self {
            Kind::Build | Kind::Test => Uses::Cpu,
            Kind::Game | Kind::Gpu => Uses::Gpu,
            Kind::Emulator => Uses::Ram,
            Kind::Quiet => Uses::All,
        }
    }

    /// Builds and tests: they take the threads they get and end by themselves.
    pub fn flexible(self) -> bool {
        self.uses() == Uses::Cpu
    }

    /// When one command starts several kinds, the first of these is what it is booked as.
    pub const RANK: [Kind; 5] = [Kind::Game, Kind::Gpu, Kind::Emulator, Kind::Build, Kind::Test];

    pub fn rank(self) -> usize {
        Kind::RANK.iter().position(|k| *k == self).unwrap_or(Kind::RANK.len())
    }
}

/// The four amounts a job books.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    /// GB of RAM.
    Ram,
    /// CPU threads.
    Cpu,
    /// Percent of the GPU.
    Gpu,
    /// GB of VRAM.
    Vram,
}

pub const PARTS: [Part; 4] = [Part::Ram, Part::Cpu, Part::Gpu, Part::Vram];

impl Part {
    pub fn name(self) -> &'static str {
        match self {
            Part::Ram => "ram",
            Part::Cpu => "cpu",
            Part::Gpu => "gpu",
            Part::Vram => "vram",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Take {
    pub ram: f64,
    pub cpu: f64,
    pub gpu: f64,
    pub vram: f64,
}

impl Take {
    pub const fn new(ram: f64, cpu: f64, gpu: f64, vram: f64) -> Take {
        Take { ram, cpu, gpu, vram }
    }

    pub fn get(&self, part: Part) -> f64 {
        match part {
            Part::Ram => self.ram,
            Part::Cpu => self.cpu,
            Part::Gpu => self.gpu,
            Part::Vram => self.vram,
        }
    }

    pub fn set(&mut self, part: Part, amount: f64) {
        match part {
            Part::Ram => self.ram = amount,
            Part::Cpu => self.cpu = amount,
            Part::Gpu => self.gpu = amount,
            Part::Vram => self.vram = amount,
        }
    }
}
