//! The hook of Claude Code. It sees every shell command of every session before it runs.
//!
//! Whatever happens in here, the session goes on: an error is written to the log and the command
//! runs as if there were no hook. A watchdog ends the hook before Claude Code would give up on it.

use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::classify::{classify, forced, pick, virsh};
use crate::config::File;
use crate::decide::request;
use crate::history::History;
use crate::measure::sample;
use crate::paths::Paths;
use crate::runtime::{Rt, Watch};
use crate::sessions::{self, Session};
use crate::state::{Job, Phase};
use crate::text::{refusal, rules};
use crate::{post, proc};

/// How long the hook waits for the state when another process holds it.
const LOCK: Duration = Duration::from_secs(3);

/// Writes a line to `errors.log` in the state directory.
pub fn log(paths: &Paths, text: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(&paths.run);
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(paths.run.join("errors.log")) {
        let _ = writeln!(file, "{:.0} {text}", crate::util::now());
    }
}

/// Runs the hook: reads the hook input from stdin and prints the answer, if there is one.
/// `patience`: seconds a job may wait in here when room is expected by then. Claude Code must
/// give the hook 30 seconds more than that.
pub fn run(patience: u64) {
    let paths = Paths::new();
    let for_panic = paths.clone();
    std::panic::set_hook(Box::new(move |info| log(&for_panic, &format!("panic: {info}"))));
    // A hook that runs into its timeout lets the command through anyway, with a notice in the
    // session. Rather end in time and in silence.
    let for_watchdog = paths.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(patience + 15));
        log(&for_watchdog, "the hook took too long and let the command run");
        // SAFETY: ends the process at once; nothing of it has to be tidied up.
        unsafe { libc::_exit(0) };
    });
    match std::panic::catch_unwind(|| answer(&paths, patience)) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => log(&paths, &format!("{err:#}")),
        Err(_) => {}
    }
}

/// Prints the answer of a hook.
pub fn say(event: &str, fields: Value) {
    let mut inner = json!({ "hookEventName": event });
    if let (Some(inner), Some(fields)) = (inner.as_object_mut(), fields.as_object()) {
        inner.extend(fields.clone());
    }
    println!("{}", json!({ "hookSpecificOutput": inner }));
}

/// What a session is told with its next command, e.g. that the kernel killed its job.
pub mod notes {
    use crate::paths::Paths;
    use std::path::PathBuf;

    fn file(paths: &Paths, sid: &str) -> PathBuf {
        let name: String = sid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        paths.run.join("notes").join(name)
    }

    pub fn leave(paths: &Paths, sid: &str, text: &str) {
        let file = file(paths, sid);
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, text);
    }

    /// The note for a session, which is gone afterwards. Costs one look at a file name when
    /// there is none, which is the case for nearly every command.
    pub fn take(paths: &Paths, sid: &str) -> Option<String> {
        let file = file(paths, sid);
        let text = std::fs::read_to_string(&file).ok()?;
        let _ = std::fs::remove_file(file);
        Some(text).filter(|t| !t.is_empty())
    }
}

fn answer(paths: &Paths, patience: u64) -> anyhow::Result<()> {
    let begun = Instant::now();
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let data: Value = serde_json::from_str(&input)?;
    let sid = data["session_id"].as_str().unwrap_or("");
    if data["hook_event_name"] == "PostToolUse" {
        return post::answer(paths, sid, &data);
    }
    let command = data["tool_input"]["command"].as_str().unwrap_or("");
    let cwd = data["cwd"].as_str().map(str::to_string).unwrap_or_else(|| crate::paths::home().to_string_lossy().into_owned());
    let mut context: Vec<String> = notes::take(paths, sid).into_iter().collect();
    let (file, _) = File::load(&paths.config);
    let found = if command.is_empty() || forced(command) { None } else { pick(classify(command, &cwd, &file.rules())) };
    let Some(found) = found else {
        if !context.is_empty() {
            say("PreToolUse", json!({ "additionalContext": context.join("\n") }));
        }
        return Ok(());
    };

    let rt = Rt::with(paths.clone(), file);
    let mut live = sessions::live(&rt.paths.claude);
    if !live.contains_key(sid) {
        // The list of sessions does not have it: the process above the hook is the session.
        match sessions::above(&cwd) {
            Some(session) => live.insert(sid.to_string(), session),
            None => anyhow::bail!("no session {sid} among the live ones, the job was not booked"),
        };
    }
    let me = live[sid].clone();
    let project = me.cwd.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let key = format!("{project}|{}", found.key);
    let history = History::load(&rt.paths.history);
    let mut req = request(sid, me.pid, &me.name, found.kind, &found.label, Some(&key), &history, &rt.ctx());
    req.outside = found.outside.clone();
    if found.label.starts_with("virsh ") {
        req.take.ram = vm_ram(&found.label);
    }

    let subagent = data.get("agent_id").is_some_and(|id| !id.is_null());
    let deadline = begun + Duration::from_secs(patience);
    let watch = Watch::new(&rt.paths.run);
    let job = loop {
        match start(&rt, &mut req, &live, deadline, subagent)? {
            Start::Go(job, more) => {
                context.extend(more);
                break job;
            }
            Start::Refuse(text) => {
                context.push(text);
                say("PreToolUse", json!({ "permissionDecision": "deny", "permissionDecisionReason": context.join("\n") }));
                return Ok(());
            }
            Start::Hold => {
                // Room is expected soon: until something changes, or a moment for the RAM to.
                if let Some(watch) = &watch {
                    watch.drain();
                    watch.wait(Duration::from_millis(1500));
                } else {
                    std::thread::sleep(Duration::from_millis(1500));
                }
                live = sessions::live(&rt.paths.claude);
                live.entry(sid.to_string()).or_insert_with(|| me.clone());
            }
        }
    };
    if job.outside.is_none() {
        if let Some(cpus) = &job.cpus {
            // The shell inherits them from the session, so that even its first `nproc` is right.
            // The follower gives the session all threads back as soon as it has found the shell.
            proc::pin(&|| vec![me.pid], &cpus.iter().copied().collect(), &rt.all_threads());
        }
        follow(&rt, &job, command);
    }
    if !context.is_empty() {
        say("PreToolUse", json!({ "additionalContext": context.join("\n") }));
    }
    Ok(())
}

enum Start {
    /// Booked, with what to tell the session.
    Go(Job, Vec<String>),
    /// Not now, but soon enough to wait in the hook.
    Hold,
    Refuse(String),
}

/// Books a job if there is room.
fn start(rt: &Rt, req: &mut Job, live: &BTreeMap<String, Session>, deadline: Instant, subagent: bool) -> anyhow::Result<Start> {
    let (sid, kind) = (req.sid.clone(), req.kind);
    let (using, machine) = sample(rt, live, 0.2, kind.uses() == crate::Uses::Gpu);
    let mut st = rt.open(LOCK)?;
    let ctx = rt.ctx();
    let me = std::process::id() as i32;
    let mine = st.queue.iter().position(|q| q.sid == sid && q.kind == kind);
    if let Some(mine) = mine {
        req.asked = st.queue[mine].asked;
    }
    for turn in st.of(&sid, &[Phase::Turn]) {
        if turn.kind == kind {
            req.asked = req.asked.min(turn.asked);
        }
    }
    let found = st.blockers(req, &using, &machine, &ctx);
    if let Some(first) = found.first() {
        let soon = Instant::now() + Duration::from_secs_f64(st.free_in(req, &using, &machine, &ctx).clamp(0.0, 86400.0)) < deadline;
        let hold = first.sid.is_some() && first.what != crate::decide::Resource::Queue && soon;
        let mine = mine.unwrap_or_else(|| {
            st.queue.push(Job { since: req.asked, ..req.clone() });
            st.queue.len() - 1
        });
        // Unless `wait` runs for it already.
        if st.queue[mine].pid.is_none_or(|pid| pid == me) {
            st.queue[mine].pid = hold.then_some(me);
        }
        let text = if hold { String::new() } else { refusal(&st, req, live, &using, &machine, &found, subagent, &ctx) };
        st.save(rt)?;
        return Ok(if hold { Start::Hold } else { Start::Refuse(text) });
    }
    if let Some(mine) = mine {
        st.queue.remove(mine);
    }
    st.jobs.retain(|j| !(j.sid == sid && j.is(Phase::Turn) && j.kind == kind));
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut job = req.clone();
    job.since = ctx.now;
    job.state = Some(if job.outside.is_some() { Phase::Running } else { Phase::Granted });
    job.until = ctx.now + 45.0;
    job.id = format!("{}-{nanos}", sid.chars().take(8).collect::<String>());
    job.pid = None;
    st.jobs.push(job.clone());
    st.divide(&ctx);
    if let Some(booked) = st.jobs.iter_mut().find(|j| j.id == job.id) {
        if booked.outside.is_none() {
            booked.narrowed = booked.cpus.clone();
        }
        job = booked.clone();
    }
    let mut context = Vec::new();
    if let Some(cpus) = &job.cpus {
        context.push(format!(
            "HW: others run jobs too, so this got {} of {} CPU threads (nproc shows it); it gets more as soon as they are done.",
            cpus.len(),
            rt.cpu.threads()
        ));
    }
    if !st.told.contains(&sid) {
        st.told.push(sid);
        context.push(rules());
    }
    st.save(rt)?;
    Ok(Start::Go(job, context))
}

/// What Claude Code and shells put around a command does not matter for telling it apart.
pub fn squash(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace() && !matches!(c, '\'' | '"' | '\\')).collect()
}

/// Starts the follower of a job: this program again, in a session of its own, so that it
/// outlives the hook and Claude Code does not wait for it.
fn follow(rt: &Rt, job: &Job, command: &str) {
    let want: String = squash(command).chars().take(3000).collect();
    let exe = std::env::current_exe().ok().filter(|p| p.is_file()).unwrap_or_else(|| "cc-hw".into());
    let mut child = Command::new(exe);
    child.args(["follow", &job.id, &want]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: setsid is safe to call between fork and exec; it touches no memory.
    unsafe {
        child.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    if let Err(err) = child.spawn() {
        log(&rt.paths, &format!("the follower did not start: {err}"));
    }
}

/// GB a virtual machine takes. It runs below libvirtd, not below the command, so earlier runs do not tell.
fn vm_ram(label: &str) -> f64 {
    let args: Vec<String> = label.split(' ').skip(1).map(str::to_string).collect();
    let (options, _, name) = virsh(&args);
    if name.is_empty() {
        return 8.0;
    }
    let output = Command::new("virsh").args(&options).args(["dominfo", &name]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    let text = output.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let kib = text.lines().find_map(|l| l.strip_prefix("Max memory:")).and_then(|rest| rest.split_whitespace().next()?.parse::<f64>().ok());
    kib.map_or(8.0, |kib| (kib / 1024.0 / 1024.0 * 10.0).round() / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_blanks_do_not_tell_commands_apart() {
        assert_eq!(squash("make  -j8 'a b' \"c\"\\\n"), "make-j8abc");
    }

    #[test]
    fn a_note_is_told_once() {
        let mut paths = Paths::new();
        paths.run = std::env::temp_dir().join(format!("cc-hw-test-notes-{}", std::process::id()));
        assert_eq!(notes::take(&paths, "abc"), None);
        notes::leave(&paths, "abc/../x", "killed");
        assert_eq!(notes::take(&paths, "abc"), None);
        assert_eq!(notes::take(&paths, "abc/../x").as_deref(), Some("killed"));
        assert_eq!(notes::take(&paths, "abc/../x"), None);
        std::fs::remove_dir_all(&paths.run).unwrap();
    }
}
