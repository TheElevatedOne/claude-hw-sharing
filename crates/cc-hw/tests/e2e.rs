//! cc-hw with real processes and cgroups. Run with `make e2e`.
//!
//! Every test has its own state directory, its own list of sessions and its own systemd slice, so
//! it never meets the jobs of real sessions. The "sessions" are shells that start what they are
//! told the way Claude Code does. A test touches no process it did not start; the jobs are short
//! and take little RAM. They need a systemd user session, `make` and `bash`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use cc_hw_core::proc;
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_cc-hw");

/// A shell that starts every line it reads as a command of its own, and prints the pid. The
/// command is started as Claude Code does it: evaluated by a shell that stays, with the text in
/// the command line of that shell. With TEXT_IN_ENV the text is in the environment of the
/// command instead, as some versions of Claude Code have it.
const SESSION: &str = r#"while IFS= read -r cmd; do
if [ -n "$TEXT_IN_ENV" ]; then __CLAUDE_CC_COMMAND_TEXT="$cmd" bash -c "$cmd" </dev/null >/dev/null 2>&1 &
else bash -c "true && eval '$cmd' </dev/null && true" </dev/null >/dev/null 2>&1 & fi
echo $!; done"#;

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    cwd: PathBuf,
}

struct World {
    dir: PathBuf,
    slice: String,
    env: Vec<(String, String)>,
    sessions: BTreeMap<String, Session>,
    /// The CPU threads of the computer.
    threads: usize,
    begun: Instant,
}

fn alive(pid: i32) -> bool {
    proc::started(pid).is_some()
}

fn wait(pid: i32, seconds: u64) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while alive(pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn sleep(seconds: f64) {
    std::thread::sleep(Duration::from_secs_f64(seconds));
}

/// How many CPU threads the processes below a command may run on.
fn threads_of(pid: i32) -> BTreeSet<usize> {
    proc::tree(pid).into_iter().filter_map(proc::affinity).map(|set| set.len()).collect()
}

impl World {
    fn new(name: &str) -> World {
        World::with(name, &[("A", false), ("B", false), ("C", false)], true, false)
    }

    /// `sessions`: (name, runs without permission prompts). `cgroups`: jobs get scopes of their own.
    /// `text_in_env`: see `SESSION`.
    fn with(name: &str, sessions: &[(&str, bool)], cgroups: bool, text_in_env: bool) -> World {
        let cpu = cc_hw_core::machine::cpu(Path::new("/sys"));
        // The test may run with a part of the CPU threads; the sessions it starts have all, as real ones.
        // SAFETY: gettid has no arguments.
        proc::set_affinity(unsafe { libc::gettid() }, &cpu.order.iter().copied().collect());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("e2e-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("claude/sessions")).unwrap();
        let slice = format!("cchwtest{name}{}.slice", std::process::id());
        std::fs::write(
            dir.join("config.toml"),
            "jobs_gb = 14\nreserve_gb = 3\nbuild_threads = 4\nspare_threads = 2\n[fake]\navail_gb = 24\nvram_gb = 1\npressure = 0\nuser_gpu = 0\n",
        )
        .unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let mut env = vec![
            ("CC_HW_RUN_DIR".to_string(), path("run")),
            ("CC_HW_STATE_DIR".to_string(), path("state")),
            ("CC_HW_CONFIG".to_string(), path("config.toml")),
            ("CC_HW_SLICE".to_string(), slice.clone()),
            ("CLAUDE_CONFIG_DIR".to_string(), path("claude")),
        ];
        if !cgroups {
            env.push(("CC_HW_NO_CGROUPS".to_string(), "1".to_string()));
        }
        // When the tests are a booked job themselves, the tool that booked them gathers what the job
        // starts in its first seconds, and would take the jobs of the tests out of their scopes.
        static SETTLED: std::sync::Once = std::sync::Once::new();
        SETTLED.call_once(|| {
            let age = proc::uptime() - proc::started(std::process::id() as i32).unwrap_or(0) as f64 / proc::ticks();
            sleep((7.0 - age).clamp(0.0, 7.0));
        });
        let mut world = World { dir, slice, env, sessions: BTreeMap::new(), threads: cpu.threads(), begun: Instant::now() };
        for (name, bypass) in sessions {
            let cwd = world.dir.join(name.to_lowercase());
            std::fs::create_dir_all(&cwd).unwrap();
            let mut command = Command::new("bash");
            command.args(["-c", SESSION, &format!("session-{name}")]);
            if *bypass {
                command.arg("--dangerously-skip-permissions");
            }
            let mut child = command.current_dir(&cwd).env("CLAUDE_CODE_SESSION_ID", name).env("TEXT_IN_ENV", if text_in_env { "1" } else { "" }).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let pid = child.id() as i32;
            let (stdin, stdout) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
            let list = json!({ "pid": pid, "procStart": proc::started(pid).unwrap().to_string(), "sessionId": name, "name": name, "cwd": cwd, "status": "busy" });
            std::fs::write(world.dir.join(format!("claude/sessions/{pid}.json")), list.to_string()).unwrap();
            world.sessions.insert(name.to_string(), Session { child, stdin, stdout, cwd });
        }
        world
    }

    fn note(&self, text: impl AsRef<str>) {
        println!("{:5.1} {}", self.begun.elapsed().as_secs_f64(), text.as_ref());
    }

    /// The directory of a session; of somebody who is no session, the one of the test.
    fn cwd(&self, session: &str) -> &Path {
        self.sessions.get(session).map_or(&self.dir, |s| &s.cwd)
    }

    fn pid(&self, session: &str) -> i32 {
        self.sessions[session].child.id() as i32
    }

    fn write(&self, session: &str, file: &str, text: &str) {
        std::fs::write(self.cwd(session).join(file), text).unwrap();
    }

    fn read(&self, session: &str, file: &str) -> String {
        std::fs::read_to_string(self.cwd(session).join(file)).unwrap_or_default().trim().to_string()
    }

    fn exists(&self, session: &str, file: &str) -> bool {
        self.cwd(session).join(file).exists()
    }

    fn makefile(&self, session: &str, lines: &[&str]) {
        let recipe: String = lines.iter().map(|line| format!("\t{line}\n")).collect();
        self.write(session, "Makefile", &format!("all:\n{recipe}"));
    }

    /// What earlier runs took, as the file holds it.
    fn remember(&self, history: Value) {
        std::fs::create_dir_all(self.dir.join("state")).unwrap();
        std::fs::write(self.dir.join("state/history.json"), history.to_string()).unwrap();
    }

    fn history(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("state/history.json")).unwrap_or_default()).unwrap_or(Value::Null)
    }

    fn state(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("run/state.json")).unwrap_or_default()).unwrap_or(json!({}))
    }

    fn jobs(&self) -> Vec<Value> {
        self.state()["jobs"].as_array().cloned().unwrap_or_default()
    }

    /// Waits until all jobs are over and their followers have written what they learned.
    fn settle(&self, seconds: u64) {
        let end = Instant::now() + Duration::from_secs(seconds);
        while !self.jobs().is_empty() && Instant::now() < end {
            sleep(0.1);
        }
        sleep(0.2);
    }

    fn command(&self, session: &str) -> Command {
        let mut command = Command::new(BIN);
        command.envs(self.env.iter().cloned()).env("CLAUDE_CODE_SESSION_ID", session).current_dir(self.cwd(session));
        command
    }

    /// Runs a command of cc-hw as a session would: (what it printed, whether it succeeded).
    fn run(&self, session: &str, args: &[&str]) -> (String, bool) {
        let output = self.command(session).args(args).stdin(Stdio::null()).output().unwrap();
        (String::from_utf8_lossy(&output.stdout).trim().to_string() + String::from_utf8_lossy(&output.stderr).trim(), output.status.success())
    }

    /// Runs the hook with this input, as Claude Code does. Returns its answer; null when it said nothing.
    fn hook_with(&self, session: &str, input: Value, patience: u64) -> Value {
        let mut child = self.command(session).args(["hook", &patience.to_string()]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "the hook never fails");
        let text = String::from_utf8_lossy(&output.stdout);
        if text.trim().is_empty() { Value::Null } else { serde_json::from_str::<Value>(&text).expect("the hook prints JSON or nothing")["hookSpecificOutput"].clone() }
    }

    fn hook(&self, session: &str, command: &str, patience: u64) -> Value {
        let input = json!({ "session_id": session, "hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": self.cwd(session), "tool_input": { "command": command } });
        self.hook_with(session, input, patience)
    }

    /// The hook after a tool ran.
    fn after(&self, session: &str, tool: &str, input: Value, response: Value) -> Value {
        let data = json!({ "session_id": session, "hook_event_name": "PostToolUse", "tool_name": tool, "cwd": self.cwd(session), "tool_input": input, "tool_response": response });
        self.hook_with(session, data, 0)
    }

    /// Lets a session run a command: first the hook, then, unless it refuses, the command.
    /// Returns (pid of the command, what the hook told the session).
    fn call(&mut self, session: &str, command: &str, patience: u64) -> (Option<i32>, String) {
        let answer = self.hook(session, command, patience);
        if answer["permissionDecision"] == "deny" {
            return (None, answer["permissionDecisionReason"].as_str().unwrap_or("").to_string());
        }
        let s = self.sessions.get_mut(session).unwrap();
        writeln!(s.stdin, "{command}").unwrap();
        let mut line = String::new();
        s.stdout.read_line(&mut line).unwrap();
        (Some(line.trim().parse().expect("the session prints the pid")), answer["additionalContext"].as_str().unwrap_or("").to_string())
    }

    fn systemctl(&self, args: &[&str]) -> String {
        let output = Command::new("systemctl").arg("--user").args(args).output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// Caps the RAM of the slice of this test.
    fn cap(&self, properties: &[&str]) {
        let mut args = vec!["set-property", "--runtime", &self.slice];
        args.extend(properties);
        self.systemctl(&args);
    }

    /// The cgroup of the slice of this test.
    fn slice_dir(&self) -> PathBuf {
        let uid = cc_hw_core::paths::uid();
        PathBuf::from(format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service")).join(&self.slice)
    }

    fn errors(&self) -> String {
        std::fs::read_to_string(self.dir.join("run/errors.log")).unwrap_or_default()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for session in self.sessions.values_mut() {
            let _ = session.child.kill();
            let _ = session.child.wait();
        }
        // What is left of the jobs of this test, and the settings of its slice.
        self.systemctl(&["stop", &self.slice]);
        self.systemctl(&["revert", &self.slice]);
        let errors = self.errors();
        self.note(format!("errors: {}", if errors.is_empty() { "none" } else { errors.as_str() }));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Uses as many CPU threads as it may, for some seconds.
fn spin(seconds: u32) -> String {
    format!("timeout {seconds} sh -c 'for i in $$(seq $$(nproc)); do (while :; do :; done) & done; wait' ; true")
}

/// A script that takes RAM in steps of 50 MB and then keeps it for a while.
const EAT: &str = "#!/bin/bash\nfor i in $(seq $1); do a[$i]=$(head -c 50M /dev/zero | tr '\\0' a); sleep 0.1; done\nsleep $2\n";

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn shares() {
    let mut w = World::new("shares");
    let all = w.threads;
    if all < 12 {
        w.note("fewer than 12 CPU threads: three builds do not each get 4, nothing checked");
        return;
    }
    for (session, seconds) in [("A", 13), ("B", 9), ("C", 3)] {
        w.makefile(session, &["nproc > nproc.txt", &spin(seconds)]);
    }
    let (a, first) = w.call("A", "make -s # shares", 0);
    sleep(1.5);
    let (b, second) = w.call("B", "make -s # shares", 0);
    sleep(1.5);
    let (c, _) = w.call("C", "make -s # shares", 0);
    sleep(1.6);
    let (a, b, c) = (a.unwrap(), b.unwrap(), c.unwrap());
    assert!(alive(a) && alive(b) && alive(c), "three builds run at once");
    let said: Vec<usize> = ["A", "B", "C"].iter().map(|s| w.read(s, "nproc.txt").parse().unwrap()).collect();
    let third = [all / 3, all.div_ceil(3)];
    w.note(format!("nproc said {said:?}"));
    assert!(said[0] == all && said[1] == all / 2 && third.contains(&said[2]), "nproc: first all, second half, third a third: {said:?}");
    for pid in [a, b] {
        let now = threads_of(pid);
        assert!(now.len() == 1 && third.contains(now.first().unwrap()), "the running ones were narrowed: {now:?}");
    }
    assert!(second.contains(&format!("{} of {all} CPU threads", all / 2)), "told the second: {second}");
    assert!(first.contains("HW: all sessions share this computer") && !second.is_empty(), "the rules, once per session: {first}");
    wait(c, 20);
    sleep(1.6);
    assert_eq!((threads_of(a), threads_of(b)), (BTreeSet::from([all / 2]), BTreeSet::from([all / 2])), "third over: half each");
    wait(b, 20);
    sleep(1.6);
    assert_eq!(threads_of(a), BTreeSet::from([all]), "second over: the first has all");
    wait(a, 20);
    w.settle(8);
    let history = w.history();
    let cpu = history["c|make"]["cpu"][0].as_f64().unwrap_or(0.0);
    w.note(format!("measured {}", history["c|make"]));
    assert!(cpu > 2.0 && cpu < third[1] as f64 + 0.5, "measured CPU of the third: {cpu}");
    assert_eq!(proc::affinity(w.pid("A")).unwrap().len(), all, "the session itself has all threads again");
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn memory() {
    let mut w = World::new("memory");
    // 1.2 GB through the file cache, 0.4 GB that the program really holds.
    w.write("A", "eat.sh", EAT);
    w.makefile("A", &["head -c 1200M /dev/zero > big.bin", "cat big.bin > /dev/null", "bash eat.sh 8 2.5"]);
    let (a, _) = w.call("A", "make -s # memory", 0);
    wait(a.unwrap(), 60);
    w.settle(8);
    let history = w.history();
    w.note(format!("measured {}", history["a|make"]));
    let ram = history["a|make"]["ram"][0].as_f64().unwrap_or(0.0);
    assert!(ram > 0.38 && ram < 0.7, "RAM without file cache is about 0.4 GB, with it 1.6: {ram}");
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn hold() {
    let mut w = World::new("hold");
    w.makefile("A", &["sleep 7"]);
    w.makefile("B", &["sleep 1"]);
    w.remember(json!({
        "a|make": { "seconds": [20, 7, 7], "ram": [12.0], "cpu": [9], "gpu": [0], "vram": [0] },
        "b|make": { "seconds": [30, 30, 30], "ram": [3.0], "cpu": [9], "gpu": [0], "vram": [0] },
    }));
    let (a, _) = w.call("A", "make -s # hold", 0);
    sleep(0.5);
    let begun = Instant::now();
    let (b, text) = w.call("B", "make -s # hold", 0);
    assert!(b.is_none() && begun.elapsed() < Duration::from_secs(2), "without patience it is refused at once");
    w.note(text.lines().take(2).collect::<Vec<_>>().join(" / "));
    assert!(text.starts_with("HW BUSY, not started. A holds 13.8 GB RAM") && text.contains("Room is expected in about"), "{text}");
    assert!(!text.contains("SendMessage"), "a build ends by itself, nobody is asked: {text}");
    let begun = Instant::now();
    let (b, _) = w.call("B", "make -s # hold", 40);
    let took = begun.elapsed().as_secs_f64();
    assert!(b.is_some() && !alive(a.unwrap()), "with patience it starts when the first is over");
    assert!(took > 4.0 && took < 8.5, "  after 4 to 8 s: {took}");
    wait(b.unwrap(), 10);
    w.settle(8);
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn turn() {
    let mut w = World::new("turn");
    w.makefile("A", &["sleep 6"]);
    w.makefile("B", &["sleep 1"]);
    w.remember(json!({
        "a|make": { "seconds": [300], "ram": [12.0], "cpu": [9], "gpu": [0], "vram": [0] },
        "b|make": { "seconds": [30], "ram": [3.0], "cpu": [9], "gpu": [0], "vram": [0] },
    }));
    let (a, _) = w.call("A", "make -s # turn", 0);
    sleep(0.4);
    let (b, text) = w.call("B", "make -s # turn", 40);
    assert!(b.is_none(), "refused, A usually takes 5 min");
    let (said, ok) = w.run("B", &["uninstall", "--dry-run"]);
    assert!(!ok && said.contains("1 jobs still run (make -s)"), "nothing is taken away below a running job: {said}");
    assert!(text.contains("Run `cc-hw wait` with run_in_background"), "{text}");
    let (said, ok) = w.run("B", &["wait"]);
    assert!(ok && !alive(a.unwrap()) && said.starts_with("HW: your turn, start it within 3 minutes: make -s"), "`wait` ended after A: {said}");
    let (b, _) = w.call("B", "make -s # turn", 0);
    assert!(b.is_some(), "B starts on its turn");
    wait(b.unwrap(), 10);
    w.settle(8);
    assert_eq!(w.run("B", &["wait"]).0, "HW: nothing of yours was refused, just start it.");
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn oom() {
    let mut w = World::new("oom");
    w.cap(&["MemoryMax=1400M", "MemoryHigh=1350M", "MemorySwapMax=0"]);
    for session in ["A", "B"] {
        w.write(session, "eat.sh", EAT);
    }
    // A takes 0.7 GB as booked. B booked 0.3 GB and takes 2.
    w.makefile("A", &["bash eat.sh 14 14 && echo fine > done.txt"]);
    w.makefile("B", &["bash eat.sh 40 2 && echo fine > done.txt"]);
    w.remember(json!({
        "a|make": { "seconds": [15], "ram": [0.75], "cpu": [1], "gpu": [0], "vram": [0] },
        "b|make": { "seconds": [15], "ram": [0.3], "cpu": [1], "gpu": [0], "vram": [0] },
    }));
    let (a, _) = w.call("A", "make -s # oom", 0);
    sleep(3.0);
    let (b, _) = w.call("B", "make -s # oom", 0);
    wait(b.unwrap(), 40);
    wait(a.unwrap(), 40);
    w.settle(8);
    assert!(w.exists("A", "done.txt"), "the one that kept its booking survives");
    assert!(!w.exists("B", "done.txt"), "the one that took more was stopped");
    let notes: Vec<String> = std::fs::read_dir(w.dir.join("run/notes")).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    assert_eq!(notes, ["B"], "only that one hears about it");
    let told = w.hook("B", "ls", 0);
    let told = told["additionalContext"].as_str().unwrap_or("");
    w.note(told);
    assert!(told.starts_with("HW: Linux killed a process of `make -s`") && told.contains("0.3 were booked"), "{told}");
    assert_eq!(w.hook("B", "ls", 0), Value::Null, "it is told once");
    let again = w.history()["b|make"]["ram"].as_array().and_then(|runs| runs.last()?.as_f64()).unwrap_or(0.0);
    assert!(again > 0.5, "it books more next time: {again}");
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn oom_alone() {
    let mut w = World::new("oomalone");
    w.cap(&["MemoryMax=600M", "MemorySwapMax=0"]);
    w.write("B", "eat.sh", EAT);
    w.makefile("B", &["sleep 0.6", "bash eat.sh 18 1 && echo fine > done.txt"]);
    let (b, _) = w.call("B", "make -s # oomalone", 0);
    wait(b.unwrap(), 30);
    w.settle(8);
    sleep(0.3);
    assert!(!w.exists("B", "done.txt"), "it was stopped");
    assert!(w.dir.join("run/notes/B").exists(), "a job that hits the cap alone hears about it");
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn game() {
    let mut w = World::new("game");
    // A program that is seen as a game: with GPUCMD (for example vkcube) it also uses the GPU.
    let gpu = std::env::var("GPUCMD").ok().filter(|c| !c.is_empty());
    let program = gpu.clone().unwrap_or_else(|| "sleep 9".into());
    w.write("A", "game.sh", &format!("#!/bin/bash\n[ \"$1\" = x ] && gamescope true\ntimeout 9 {program} >/dev/null 2>&1\ntrue\n"));
    w.makefile("B", &["nproc > nproc.txt", "sleep 1"]);
    let (a, _) = w.call("A", "bash game.sh", 0);
    sleep(3.0);
    let (b, _) = w.call("B", "make -s # game", 0);
    assert!(b.is_some(), "a build beside the game");
    wait(b.unwrap(), 10);
    // A game that was never measured books 6 threads; the build has the others.
    let left = (w.threads - 6).max(4).min(w.threads);
    assert_eq!(w.read("B", "nproc.txt"), left.to_string(), "  with the threads the game leaves");
    wait(a.unwrap(), 20);
    w.settle(15);
    let history = w.history();
    w.note(format!("measured {}", history["a|game.sh"]));
    assert!(history["a|game.sh"]["seconds"][0].as_f64().unwrap_or(0.0) >= 8.0, "the game was followed to its end");
    match gpu {
        Some(_) => assert!(history["a|game.sh"]["gpu"][0].as_f64().unwrap_or(0.0) > 0.5, "GPU use was measured"),
        None => w.note("no GPUCMD: the GPU use of the game was not checked"),
    }
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn detached() {
    // With and without the text of the command in the environment.
    for text_in_env in [false, true] {
        let mut w = World::with(if text_in_env { "detachedenv" } else { "detached" }, &[("A", false), ("B", false)], true, text_in_env);
        // The program leaves the shell at once, before the follower can have found the shell.
        w.write("A", "game.sh", "#!/bin/bash\n(setsid sleep 6 & echo $! > pid.txt)\n[ \"$1\" = x ] && gamescope true\nsleep 2\n");
        // Another session does the same with the same command at the same time.
        w.write("B", "game.sh", "#!/bin/bash\n(setsid sleep 6 & echo $! > pid.txt)\n[ \"$1\" = x ] && gamescope true\nsleep 2\n");
        w.remember(json!({
            "a|game.sh": { "seconds": [8], "ram": [1.0], "cpu": [1], "gpu": [5], "vram": [0.1] },
            "b|game.sh": { "seconds": [8], "ram": [1.0], "cpu": [1], "gpu": [5], "vram": [0.1] },
        }));
        let (a, _) = w.call("A", "bash game.sh", 0);
        let (b, text) = w.call("B", "bash game.sh", 0);
        assert!(b.is_some(), "two light games fit: {text}");
        sleep(1.5);
        let scope_of = |session: &str| w.jobs().iter().find(|j| j["sid"] == session).and_then(|j| j["scope"].as_str().map(str::to_string)).unwrap_or_default();
        for (session, shell) in [("A", a.unwrap()), ("B", b.unwrap())] {
            let sleeper: i32 = w.read(session, "pid.txt").parse().unwrap();
            assert!(alive(sleeper) && !proc::tree(shell).contains(&sleeper), "it is not below the shell");
            let scope = scope_of(session);
            assert!(!scope.is_empty() && proc::cgroup(sleeper).ends_with(&format!("{}/{scope}", w.slice)), "a detached program lands in the scope of its own job ({session}, text in env: {text_in_env}): {}", proc::cgroup(sleeper));
        }
        let sleeper: i32 = w.read("A", "pid.txt").parse().unwrap();
        wait(a.unwrap(), 10);
        sleep(1.0);
        assert_eq!(w.jobs().len(), 2, "the games go on after their commands ended");
        wait(sleeper, 10);
        w.settle(8);
        for job in w.jobs() {
            let scope = w.slice_dir().join(job["scope"].as_str().unwrap_or(""));
            let members: Vec<String> = proc::members(&scope).into_iter().map(|pid| format!("{pid} {}", proc::program(pid))).collect();
            w.note(format!("left ({text_in_env}): {} {} since {} members {members:?}", job["sid"], job["what"], job["since"]));
        }
        assert!(w.jobs().is_empty());
        assert_eq!(w.errors(), "");
    }
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn a_daemon_that_stays() {
    let mut w = World::new("daemon");
    let all = w.threads;
    if all < 8 {
        w.note("fewer than 8 CPU threads: two builds do not share, nothing checked");
        return;
    }
    // The build of A leaves a daemon behind, as Gradle does. B builds at the same time.
    w.makefile("A", &["(setsid sleep 9 & echo $$! > pid.txt)", "sleep 3"]);
    w.makefile("B", &["sleep 7"]);
    let (b, _) = w.call("B", "make -s # daemon", 0);
    sleep(0.5);
    let (a, _) = w.call("A", "make -s # daemon", 0);
    sleep(1.5);
    let daemon: i32 = w.read("A", "pid.txt").parse().unwrap();
    assert_eq!(proc::affinity(daemon).unwrap().len(), all / 2, "while both build it has the half of A");
    wait(a.unwrap(), 10);
    sleep(1.0);
    assert!(alive(daemon) && alive(b.unwrap()));
    assert_eq!(proc::affinity(daemon).unwrap().len(), all, "the build is over: the daemon may use all threads for the next one");
    wait(b.unwrap(), 10);
    w.settle(8);
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn the_hook_always_answers_in_time() {
    let mut w = World::new("intime");
    w.makefile("A", &["sleep 12"]);
    w.makefile("B", &["sleep 1"]);
    // A usually takes 3 s, so B waits in the hook. This time A takes longer.
    w.remember(json!({
        "a|make": { "seconds": [3, 3, 3], "ram": [12.0], "cpu": [9], "gpu": [0], "vram": [0] },
        "b|make": { "seconds": [30, 30, 30], "ram": [3.0], "cpu": [9], "gpu": [0], "vram": [0] },
    }));
    let (a, _) = w.call("A", "make -s # intime", 0);
    sleep(0.5);
    let begun = Instant::now();
    let (b, text) = w.call("B", "make -s # intime", 4);
    let took = begun.elapsed().as_secs_f64();
    assert!(b.is_none() && text.starts_with("HW BUSY"), "A is overdue: no more waiting in the hook: {text}");
    assert!(took > 1.5 && took < 6.0, "it waited a little and gave up before its 4 s were over: {took}");

    // Another process holds the state and does not let go: the command runs, unbooked.
    let lock = std::fs::File::create(w.dir.join("run/lock")).unwrap();
    // SAFETY: flock on a descriptor this test owns.
    assert_eq!(unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX) }, 0);
    let begun = Instant::now();
    let answer = w.hook("C", "make -s # intime", 30);
    let took = begun.elapsed().as_secs_f64();
    assert_eq!(answer, Value::Null, "no answer: the command runs");
    assert!(took > 2.5 && took < 6.0, "after 3 s: {took}");
    drop(lock);
    assert!(w.errors().contains("the state is held by another process"), "and it is in the log: {}", w.errors());
    wait(a.unwrap(), 20);
    w.settle(8);
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn an_error_in_the_hook_never_stops_a_session() {
    let mut w = World::new("errors");
    w.makefile("A", &["sleep 1"]);
    // Something else than the hook input.
    for input in ["", "not json", "[1, 2]", "{\"tool_input\": 7}"] {
        let mut child = w.command("A").args(["hook", "5"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success() && output.stdout.is_empty(), "{input:?}");
    }
    // A state file that cannot be read: it is replaced and the job is booked.
    std::fs::create_dir_all(w.dir.join("run")).unwrap();
    std::fs::write(w.dir.join("run/state.json"), "{\"jobs\": [{\"kind\": \"wrong\"").unwrap();
    let (a, _) = w.call("A", "make -s # errors", 0);
    sleep(0.5);
    assert_eq!(w.jobs().len(), 1, "the job is booked");
    assert!(w.errors().contains("state.json could not be read"));
    // A history that cannot be read counts as none.
    std::fs::create_dir_all(w.dir.join("state")).unwrap();
    std::fs::write(w.dir.join("state/history.json"), "{{{").unwrap();
    assert_eq!(w.hook("B", "make -s # errors", 0)["permissionDecision"], Value::Null);
    wait(a.unwrap(), 10);
    w.settle(50);
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn questions_and_answers() {
    let mut w = World::with("ask", &[("A", false), ("B", false), ("C", true)], true, false);
    w.makefile("B", &["sleep 1"]);
    let (said, ok) = w.run("A", &["quiet", "5", "frame", "times"]);
    assert!(ok && said.starts_with("HW: quiet until"), "{said}");
    let (b, text) = w.call("B", "make -s # ask", 0);
    assert!(b.is_none());
    w.note(&text);
    assert!(text.starts_with("HW BUSY, not started. A needs a quiet machine: frame times, for"), "{text}");
    let question = "HW? B wants to run make -s (3.0 GB RAM, 4 CPU threads). You run frame times";
    assert!(text.contains("1. SendMessage to \"A\" with this text:") && text.contains(question), "{text}");
    assert!(text.contains("2. Run `cc-hw wait` with run_in_background"), "{text}");

    // A subagent asks nobody and waits in the foreground.
    let input = json!({ "session_id": "B", "agent_id": "agent-1", "hook_event_name": "PreToolUse", "tool_name": "Bash", "cwd": w.cwd("B"), "tool_input": { "command": "make -s # ask" } });
    let text = w.hook_with("B", input, 0)["permissionDecisionReason"].as_str().unwrap_or("").to_string();
    assert!(!text.contains("SendMessage") && text.contains("Run `cc-hw wait` in the foreground, timeout 600000"), "{text}");
    // Claude Code holds messages between a session that bypasses permissions and one that does not.
    w.makefile("C", &["sleep 1"]);
    let (_, text) = w.call("C", "make -s # ask", 0);
    assert!(text.starts_with("HW BUSY") && !text.contains("SendMessage"), "{text}");

    // B sends the question: it is not suggested twice.
    assert_eq!(w.after("B", "SendMessage", json!({ "to": "A", "message": format!("{question}.") }), json!({})), Value::Null);
    let (_, text) = w.call("B", "make -s # ask", 0);
    assert!(text.contains("You asked it") && !text.contains("SendMessage"), "{text}");
    // A answers. The yes works at once, for this kind and size of job only.
    w.after("A", "SendMessage", json!({ "to": "B", "message": "HW: yes\nGo ahead." }), json!({}));
    w.write("B", "game.sh", "#!/bin/bash\n[ \"$1\" = x ] && gamescope true\nsleep 1\n");
    let (game, text) = w.call("B", "bash game.sh", 0);
    assert!(game.is_none() && text.contains("needs a quiet machine"), "nobody asked about a game: {text}");
    let (b, text) = w.call("B", "make -s # ask", 0);
    assert!(b.is_some(), "{text}");
    assert_eq!(w.read("B", "Makefile").len() > 0, true);
    wait(b.unwrap(), 10);
    w.settle(8);

    // `HW: wait 10` is told to the next one who is refused.
    w.after("A", "SendMessage", json!({ "to": "C", "message": "HW: wait 10" }), json!({}));
    let (_, text) = w.call("C", "make -s # ask", 0);
    assert!(text.contains("it said 10 min more"), "{text}");
    let (said, _) = w.run("A", &["done"]);
    assert_eq!(said, "HW: released.");
    let (c, _) = w.call("C", "make -s # ask", 0);
    assert!(c.is_some(), "quiet is over");
    wait(c.unwrap(), 10);
    w.settle(8);
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn a_claim_and_its_program_count_once() {
    let mut w = World::new("claim");
    let (said, ok) = w.run("A", &["claim", "game", "2", "a", "game", "outside", "2G"]);
    assert!(ok && said.starts_with("HW: yours until"), "{said}");
    let claim = w.jobs()[0].clone();
    assert_eq!((claim["what"].as_str(), claim["take"]["ram"].as_f64(), claim["state"].as_str()), (Some("a game outside"), Some(2.0), Some("claim")));
    let status = w.run("B", &["status"]).0;
    assert!(status.contains("Booked: 2.0 GB RAM, 6 of"), "{status}");
    // The announced program starts: together they are one game, not two.
    w.write("A", "game.sh", "#!/bin/bash\n[ \"$1\" = x ] && gamescope true\nsleep 4\n");
    let (a, _) = w.call("A", "bash game.sh", 0);
    sleep(1.0);
    let status = w.run("B", &["status"]).0;
    w.note(&status);
    assert!(status.contains("Booked: 4.0 GB RAM, 6 of"), "{status}");
    let (said, _) = w.run("A", &["done"]);
    assert_eq!(said, "HW: released.");
    assert_eq!(w.jobs().len(), 1, "the claim is given back, the game runs on");
    assert!(!w.run("A", &["claim", "nonsense", "2", "x"]).1);
    assert!(!w.run("nobody", &["done"]).1, "outside of a session there is nothing to give back");
    wait(a.unwrap(), 10);
    w.settle(70);
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "needs a systemd user session; run with `make e2e`"]
fn more_ram_for_a_session_that_runs_alone() {
    let mut w = World::new("more");
    let gb = |file: PathBuf| std::fs::read_to_string(file).unwrap_or_default().trim().parse::<f64>().unwrap_or(0.0) / (1u64 << 30) as f64;
    w.makefile("A", &["sleep 8"]);
    w.makefile("B", &["sleep 3"]);
    let (b, _) = w.call("B", "make -s # more", 0);
    sleep(0.5);
    let (said, ok) = w.run("A", &["more", "20G", "5", "linking", "a", "big", "program."]);
    assert!(!ok && said.starts_with("HW: not now, you are not alone. B runs make -s"), "{said}");
    wait(b.unwrap(), 10);
    w.settle(8);
    let (a, _) = w.call("A", "make -s # more", 0);
    sleep(0.5);
    let (said, ok) = w.run("A", &["more", "12", "5", "why"]);
    assert!(!ok && said.contains("jobs may take 14 GB anyway"), "{said}");
    let (said, ok) = w.run("A", &["more", "30G", "5", "linking", "a", "big", "program."]);
    w.note(&said);
    // 24 GB are free and 4 stay free for the computer: 20 at most.
    let question = "HW: May A use up to 20 of";
    assert!(ok && said.contains(question) && said.contains("for 5 minutes? linking a big program. No other session runs jobs"), "{said}");
    assert_eq!(w.state()["more"]["granted"], false);
    // The user says no.
    let told = w.after("A", "AskUserQuestion", json!({ "questions": [] }), json!({ "answers": { format!("{question} 31 GB RAM for 5 minutes?"): "No" } }));
    assert_eq!(told["additionalContext"], "HW: the user did not allow more RAM; stay below 14 GB.");
    assert_eq!(w.state()["more"], Value::Null);
    // Asked again, the user says yes: the cap of the slice goes up by itself.
    assert!(w.run("A", &["more", "20", "5", "linking"]).1);
    let told = w.after("A", "AskUserQuestion", json!({ "answers": { format!("{question} 31 GB RAM for 5 minutes?"): "Yes" } }), json!({}));
    let told = told["additionalContext"].as_str().unwrap_or("").to_string();
    assert!(told.starts_with("HW: jobs may take 20 GB until") && told.contains("`cc-hw done ram`"), "{told}");
    assert_eq!(gb(w.slice_dir().join("memory.max")), 20.0);
    assert!(w.run("B", &["status"]).0.contains("A may use 20 GB for jobs until"));
    let (said, ok) = w.run("B", &["more", "20", "5", "me too"]);
    assert!(!ok && said.starts_with("HW: A has 20 GB until"), "{said}");
    // Another question of the user changes nothing.
    assert_eq!(w.after("A", "AskUserQuestion", json!({}), json!({ "answers": { "Which colour?": "Yes" } })), Value::Null);
    assert_eq!(w.run("A", &["done", "ram"]).0, "HW: extra RAM given back.");
    assert_eq!(gb(w.slice_dir().join("memory.max")), 14.0, "the cap is the usual one again");
    wait(a.unwrap(), 10);
    w.settle(8);
    assert_eq!(w.errors(), "");
}

#[test]
#[ignore = "run with `make e2e`"]
fn bookings_only_without_cgroups() {
    let mut w = World::with("plain", &[("A", false), ("B", false), ("C", false)], false, false);
    let all = w.threads;
    let status = w.run("A", &["status"]).0;
    assert!(status.lines().next().unwrap_or("").contains("no RAM cap"), "{status}");
    let doctor = w.run("A", &["doctor"]).0;
    assert!(doctor.contains("bookings only: jobs are booked and share the CPU threads, but there is no RAM cap"), "{doctor}");
    assert!(w.run("A", &["more", "20", "5", "why"]).0.starts_with("HW: there is no RAM cap"));
    if all >= 8 {
        // Shares: two builds, half of the threads each, and all again for the one that is left.
        w.makefile("A", &["nproc > nproc.txt", "sleep 6"]);
        w.makefile("B", &["nproc > nproc.txt", "sleep 2"]);
        let (a, _) = w.call("A", "make -s # plain", 0);
        sleep(1.0);
        let (b, text) = w.call("B", "make -s # plain", 0);
        sleep(1.2);
        assert_eq!((w.read("A", "nproc.txt"), w.read("B", "nproc.txt")), (all.to_string(), (all / 2).to_string()));
        assert!(text.contains(&format!("{} of {all} CPU threads", all / 2)), "{text}");
        assert_eq!(threads_of(a.unwrap()), BTreeSet::from([all / 2]), "the running one was narrowed");
        assert!(w.jobs().iter().all(|j| j["scope"].is_null() && j["state"] == "running"), "booked, without a scope: {:?}", w.jobs());
        wait(b.unwrap(), 10);
        sleep(1.5);
        assert_eq!(threads_of(a.unwrap()), BTreeSet::from([all]), "the other is over: all threads");
        wait(a.unwrap(), 10);
        w.settle(8);
        assert_eq!(w.history()["a|make"]["seconds"].as_array().map(Vec::len), Some(1), "how long it took is learned");
        assert!(w.history()["a|make"]["ram"].as_array().is_none_or(Vec::is_empty), "its RAM is not");
    }
    // Turn: a refused job waits and then starts.
    w.makefile("A", &["sleep 5"]);
    w.makefile("B", &["sleep 1"]);
    w.remember(json!({
        "a|make": { "seconds": [300], "ram": [12.0], "cpu": [9], "gpu": [0], "vram": [0] },
        "b|make": { "seconds": [30], "ram": [8.0], "cpu": [9], "gpu": [0], "vram": [0] },
    }));
    let (a, _) = w.call("A", "make -s # plain turn", 0);
    sleep(0.4);
    let (b, text) = w.call("B", "make -s # plain turn", 0);
    assert!(b.is_none() && text.contains("A holds 13.8 GB RAM (7.2 GB are free for jobs, this needs 9.2)"), "24 GB are free, 3 stay free: {text}");
    let (said, _) = w.run("B", &["wait"]);
    assert!(!alive(a.unwrap()) && said.starts_with("HW: your turn"), "{said}");
    let (b, _) = w.call("B", "make -s # plain turn", 0);
    assert!(b.is_some());
    wait(b.unwrap(), 10);
    w.settle(8);
    assert_eq!(w.errors(), "");
}
