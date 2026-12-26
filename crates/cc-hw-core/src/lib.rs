//! Claude Code sessions share the RAM, CPU threads and GPU of one computer.
//!
//! A hook sees every shell command of every session before it runs. A command that builds, tests,
//! starts a game, an emulator or a GPU program is a job: it books RAM, CPU threads, GPU time and
//! VRAM, as much as its last runs took. Jobs of all sessions run side by side while the bookings
//! fit; what does not fit waits.

/// What a job is. The kind decides the guess for a job that was never measured and what it
/// mostly uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Build,
    Test,
    Game,
    Gpu,
    Emulator,
    Quiet,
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
