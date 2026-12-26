//! The Claude Code sessions that run on this computer.

use std::collections::BTreeMap;
use std::path::Path;

use crate::proc;
use crate::util::read;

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

/// The live sessions by id, from the list Claude Code keeps in its directory.
///
/// Claude Code does not document that list. It is read here and nowhere else; `doctor` tells
/// when it is not as expected.
pub fn live(claude: &Path) -> BTreeMap<String, Session> {
    let mut out = BTreeMap::new();
    let Ok(files) = std::fs::read_dir(claude.join("sessions")) else { return out };
    for file in files.flatten() {
        if file.path().extension().is_none_or(|e| e != "json") {
            continue;
        }
        if let Some((id, session)) = parse(&read(file.path())) {
            out.insert(id, session);
        }
    }
    out
}

/// One file of that list; None when its process is gone or the file is something else.
fn parse(text: &str) -> Option<(String, Session)> {
    let data: serde_json::Value = serde_json::from_str(text).ok()?;
    let pid = i32::try_from(data["pid"].as_i64()?).ok()?;
    let id = data["sessionId"].as_str()?.to_string();
    // A pid may belong to another process by now; the start time tells.
    let start = match &data["procStart"] {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    if proc::started(pid)?.to_string() != start {
        return None;
    }
    let cwd = data["cwd"].as_str().unwrap_or("").to_string();
    let name = data["name"].as_str().filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| basename(&cwd));
    Some((id, Session { pid, cg: proc::cgroup(pid), status: data["status"].as_str().unwrap_or("").to_string(), name, bypass: bypass(pid), cwd }))
}

fn basename(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string()
}

fn bypass(pid: i32) -> bool {
    let line = read(format!("/proc/{pid}/cmdline"));
    line.contains("--dangerously-skip-permissions") || line.contains("bypassPermissions")
}

/// The session a hook runs in when the list does not have it: the nearest process above the
/// hook that is Claude Code.
pub fn above(cwd: &str) -> Option<Session> {
    let mut pid = std::process::id() as i32;
    for _ in 0..8 {
        pid = proc::parent(pid).filter(|p| *p > 1)?;
        let comm = read(format!("/proc/{pid}/comm"));
        if comm.trim() == "claude" {
            return Some(Session { pid, cwd: cwd.to_string(), cg: proc::cgroup(pid), status: String::new(), name: basename(cwd), bypass: bypass(pid) });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_counts_while_its_process_is_the_same() {
        let me = std::process::id() as i32;
        let start = proc::started(me).unwrap();
        let text = |start: &str, name: &str| format!(r#"{{"pid": {me}, "procStart": {start}, "sessionId": "abc", "cwd": "/work/thing/", "status": "busy"{name}}}"#);
        let (id, session) = parse(&text(&format!("\"{start}\""), "")).unwrap();
        assert_eq!((id.as_str(), session.pid, session.name.as_str(), session.status.as_str()), ("abc", me, "thing", "busy"));
        assert!(!session.cg.is_empty() && !session.bypass);
        assert_eq!(parse(&text(&start.to_string(), r#", "name": "My session""#)).unwrap().1.name, "My session");
        assert_eq!(parse(&text("12", "")), None, "another process has that pid now");
        assert_eq!(parse("{}"), None);
        assert_eq!(parse("not json"), None);
    }
}
