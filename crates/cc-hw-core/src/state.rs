//! Jobs, queue and answers of all sessions.
//!
//! Programs of different versions read and write this at the same time: a `wait` or a follower
//! that was started before an update keeps running with its old code. So fields are only ever
//! added, every field has a default, and fields this version does not know are kept as they are.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Kind, Take};

/// The version of the format, for the day it has to change in a way old code cannot read.
pub const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Booked; its command is about to start.
    Granted,
    /// Its command runs.
    Running,
    /// `wait` ended: the place is kept free for the session to start it.
    Turn,
    /// Announced with `claim` or `quiet`.
    Claim,
}

/// A job: one that runs, one that is booked, or one that waits in the queue.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Job {
    pub id: String,
    /// The session it belongs to, its process and its name.
    pub sid: String,
    pub session_pid: i32,
    pub name: String,
    pub kind: Kind,
    /// The command, as sessions are told.
    pub what: String,
    /// What earlier runs are remembered by; none for what was announced by hand.
    pub key: Option<String>,
    /// Seconds it usually takes.
    pub usual: Option<f64>,
    /// What it books.
    pub take: Take,
    /// Its booking comes from measured runs, not from a guess.
    pub known: bool,
    /// It usually takes a few seconds: it never waits for CPU threads and nobody waits for it.
    pub light: bool,
    /// When it started; for one that waits, since when.
    pub since: f64,
    /// When its session first asked for it. Who asked first goes first.
    pub asked: f64,
    /// A pattern for `pgrep -f` when the program does not run below the shell.
    pub outside: Option<String>,
    /// How long it was announced for.
    pub minutes: Option<f64>,
    /// None for a job in the queue.
    pub state: Option<Phase>,
    /// When a booking without a command (granted, turn, claim) ends.
    pub until: f64,
    /// The process that waits for it (`wait`, or a hook that holds the command).
    pub pid: Option<i32>,
    /// The shell that runs it.
    pub shell: Option<i32>,
    /// Its systemd scope; none when it could not get one.
    pub scope: Option<String>,
    /// What it was seen to take so far.
    pub seen: Option<Take>,
    /// The CPU threads it may use; none means all.
    pub cpus: Option<Vec<usize>>,
    /// The CPU threads the hook left to the session, so that the shell of this job is born with
    /// its share. The follower gives the session all threads back.
    pub narrowed: Option<Vec<usize>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Job {
    pub fn is(&self, phase: Phase) -> bool {
        self.state == Some(phase)
    }

    /// False for what runs outside of the capped cgroup: claimed programs, Steam games,
    /// virtual machines.
    pub fn inside(&self) -> bool {
        self.key.as_deref().is_some_and(|k| !k.is_empty()) && self.outside.is_none()
    }
}

/// The yes of one session to a job of another.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Permit {
    pub by: String,
    pub to: String,
    /// It covers jobs that use the same and are about as big as the one that was asked about.
    pub uses: Option<crate::Uses>,
    pub take: Option<Take>,
    /// It covers running beside what ran at that time.
    pub at: f64,
    pub until: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// More RAM than the cap for one session: asked for, or granted by the user.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct More {
    pub sid: String,
    pub session_pid: i32,
    pub name: String,
    pub gb: f64,
    pub minutes: f64,
    pub granted: bool,
    pub until: f64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub v: u32,
    /// What runs, is booked or announced.
    pub jobs: Vec<Job>,
    /// What was refused and waits.
    pub queue: Vec<Job>,
    pub permits: Vec<Permit>,
    /// Sessions that were told the rules.
    pub told: Vec<String>,
    /// `asker>asked`: when one session sent its question to another.
    pub asked: BTreeMap<String, f64>,
    /// Until when a session said it needs (`HW: wait N`).
    pub said: BTreeMap<String, f64>,
    /// What a session is told with its next command.
    pub notes: BTreeMap<String, String>,
    pub more: Option<More>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl State {
    /// The jobs of a session, in these states (all when none are given).
    pub fn of(&self, sid: &str, phases: &[Phase]) -> Vec<&Job> {
        self.jobs.iter().filter(|j| j.sid == sid && (phases.is_empty() || j.state.is_some_and(|p| phases.contains(&p)))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_of_a_newer_version_survive() {
        let text = r#"{"v": 7, "jobs": [{"id": "a", "sid": "s", "kind": "game", "take": {"ram": 2, "cpu": 6, "gpu": 50, "vram": 1, "watts": 300},
            "state": "running", "priority": "high"}], "queue": [], "more": null, "fans": {"speed": 3}}"#;
        let mut state: State = serde_json::from_str(text).unwrap();
        assert_eq!((state.jobs[0].kind, state.jobs[0].take.cpu, state.jobs[0].state), (Kind::Game, 6.0, Some(Phase::Running)));
        state.jobs[0].light = true;
        let back: Value = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(back["fans"]["speed"], 3);
        assert_eq!(back["jobs"][0]["priority"], "high");
        assert_eq!(back["jobs"][0]["light"], true);
        assert_eq!(back["v"], 7);
    }

    #[test]
    fn an_old_or_empty_file_gets_defaults() {
        let state: State = serde_json::from_str("{}").unwrap();
        assert!(state.jobs.is_empty() && state.more.is_none());
        let job: Job = serde_json::from_str(r#"{"sid": "x"}"#).unwrap();
        assert_eq!((job.kind, job.state, job.cpus), (Kind::Build, None, None));
    }
}
