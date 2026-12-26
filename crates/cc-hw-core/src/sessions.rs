//! The Claude Code sessions that run on this computer.

/// A live session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub pid: i32,
    pub cwd: String,
    /// Its cgroup, as a directory below /sys/fs/cgroup.
    pub cg: String,
    pub status: String,
    /// The name other sessions message it by.
    pub name: String,
    /// It runs without permission prompts. Claude Code holds messages between such a session
    /// and one that asks.
    pub bypass: bool,
}
