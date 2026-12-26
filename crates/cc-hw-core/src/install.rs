//! `install`, `uninstall` and `import`: what cc-hw puts on a computer besides its program.
//!
//! Three things: the systemd slice that caps the RAM of all jobs, an example config, and the
//! plugin that gives every Claude Code session the hooks and the skill. The plugin is registered
//! through the `claude plugin` command line; cc-hw never edits a settings file.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::history::{Entry, History};
use crate::paths::Paths;
use crate::runtime::Rt;
use crate::state::Phase;
use crate::systemd;

pub const PLUGIN: &str = "cc-hw@claude-hw-sharing";
pub const MARKETPLACE: &str = "claude-hw-sharing";
/// Where the marketplace comes from when no checkout is named.
pub const SOURCE: &str = "TheElevatedOne/claude-hw-sharing";
const EXAMPLE: &str = include_str!("../../../data/config.example.toml");

/// One change, and how to make it.
pub struct Step {
    pub what: String,
    act: Box<dyn Fn() -> Result<(), String>>,
}

/// What a command would do.
#[derive(Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// What the user should know, changed or not.
    pub notes: Vec<String>,
    /// Why nothing can be done.
    pub refused: Option<String>,
}

impl Plan {
    fn step(&mut self, what: impl Into<String>, act: impl Fn() -> Result<(), String> + 'static) {
        self.steps.push(Step { what: what.into(), act: Box::new(act) });
    }

    /// Makes the changes, one after the other. Returns what was done and whether all of it worked.
    pub fn run(&self) -> (Vec<String>, bool) {
        let mut lines = Vec::new();
        for step in &self.steps {
            match (step.act)() {
                Ok(()) => lines.push(format!("done    {}", step.what)),
                Err(err) => {
                    lines.push(format!("FAILED  {}: {err}", step.what));
                    return (lines, false);
                }
            }
        }
        (lines, true)
    }
}

/// The directory for the units of the systemd user manager.
fn unit_dir() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::paths::home().join(".config"));
    config.join("systemd/user")
}

fn claude(args: &[&str]) -> Result<String, String> {
    match Command::new("claude").args(args).stdin(Stdio::null()).stderr(Stdio::piped()).output() {
        Ok(done) if done.status.success() => Ok(String::from_utf8_lossy(&done.stdout).into_owned()),
        Ok(done) => {
            let text = format!("{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
            Err(text.trim().lines().last().unwrap_or("failed").chars().take(300).collect())
        }
        Err(err) => Err(format!("`claude` did not start: {err}")),
    }
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    match Command::new("systemctl").arg("--user").args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).output() {
        Ok(done) if done.status.success() => Ok(()),
        Ok(done) => Err(String::from_utf8_lossy(&done.stderr).trim().chars().take(200).collect()),
        Err(err) => Err(err.to_string()),
    }
}

/// What Claude Code knows of the plugin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registered {
    /// `claude` could be asked.
    pub asked: bool,
    pub marketplace: bool,
    pub installed: bool,
    pub enabled: bool,
    pub version: String,
}

/// Reads the answers of `claude plugin marketplace list --json` and `claude plugin list --json`.
pub fn registered_from(marketplaces: &str, plugins: &str) -> Registered {
    let list = |text: &str| serde_json::from_str::<Value>(text).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let plugin = list(plugins).into_iter().find(|p| p["id"] == PLUGIN);
    Registered {
        asked: true,
        marketplace: list(marketplaces).iter().any(|m| m["name"] == MARKETPLACE),
        installed: plugin.is_some(),
        enabled: plugin.as_ref().is_some_and(|p| p["enabled"] == true),
        version: plugin.as_ref().and_then(|p| p["version"].as_str()).unwrap_or("").to_string(),
    }
}

pub fn registered() -> Registered {
    match (claude(&["plugin", "marketplace", "list", "--json"]), claude(&["plugin", "list", "--json"])) {
        (Ok(marketplaces), Ok(plugins)) => registered_from(&marketplaces, &plugins),
        _ => Registered::default(),
    }
}

/// Hooks in the user's settings that run the booking of something else on the same commands.
/// Both at once would book every job twice.
pub fn other_booking_hooks(claude_dir: &Path) -> Vec<String> {
    let settings: Value = serde_json::from_str(&crate::util::read(claude_dir.join("settings.json"))).unwrap_or(Value::Null);
    let mut out = Vec::new();
    for group in settings["hooks"]["PreToolUse"].as_array().into_iter().flatten() {
        if !group["matcher"].as_str().unwrap_or("").split('|').any(|tool| tool == "Bash" || tool == "*" || tool.is_empty()) {
            continue;
        }
        for hook in group["hooks"].as_array().into_iter().flatten() {
            let command = hook["command"].as_str().unwrap_or("");
            let words: Vec<&str> = command.split_whitespace().collect();
            let books = words.windows(2).any(|pair| pair[1] == "hook" && pair[0].rsplit('/').next().is_some_and(|program| program == "hw" || program == "cc-hw"));
            if books {
                out.push(command.to_string());
            }
        }
    }
    out
}

/// What `install` would change. `from`: a checkout to take the plugin from.
pub fn install(paths: &Paths, from: Option<&Path>) -> Plan {
    let mut plan = Plan::default();
    let rt = Rt::new(paths.clone());

    if rt.cgroups.full() {
        let file = unit_dir().join(&paths.slice);
        let unit = systemd::slice_unit(&rt.limits);
        if crate::util::read(&file) != unit {
            let (slice, gb) = (paths.slice.clone(), rt.limits.jobs_gb);
            let live = rt.slice.as_ref().is_some_and(|dir| dir.exists());
            plan.step(format!("write {} (all jobs together get {gb:.0} GB RAM)", file.display()), move || {
                std::fs::create_dir_all(file.parent().unwrap_or(Path::new("/"))).map_err(|e| e.to_string())?;
                std::fs::write(&file, &unit).map_err(|e| e.to_string())?;
                systemctl(&["daemon-reload"])?;
                // A slice that is in use takes the new numbers at once.
                if live { systemd::set_cap(&slice, gb) } else { Ok(()) }
            });
        }
    } else {
        plan.notes.push(format!("No RAM cap on this computer: {}. Jobs are booked and share the CPU threads all the same.", rt.cgroups.missing().join("; ")));
    }

    if !paths.config.exists() {
        let file = paths.config.clone();
        plan.step(format!("write {} (an example, every line commented out)", file.display()), move || {
            std::fs::create_dir_all(file.parent().unwrap_or(Path::new("/"))).map_err(|e| e.to_string())?;
            std::fs::write(&file, EXAMPLE).map_err(|e| e.to_string())
        });
    }

    let source = from.map_or_else(|| SOURCE.to_string(), |dir| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()).to_string_lossy().into_owned());
    let known = registered();
    if !known.asked {
        plan.notes.push(format!(
            "Claude Code (`claude`) was not found or did not answer, so the plugin is not registered. Later: `claude plugin marketplace add {source}` and `claude plugin install {PLUGIN}`."
        ));
    } else {
        if !known.marketplace {
            let source = source.clone();
            plan.step(format!("claude plugin marketplace add {source}"), move || claude(&["plugin", "marketplace", "add", &source]).map(drop));
        }
        if !known.installed {
            plan.step(format!("claude plugin install {PLUGIN} (hooks and the hw-sharing skill for every session)"), || claude(&["plugin", "install", PLUGIN]).map(drop));
        } else if !known.enabled {
            plan.step(format!("claude plugin enable {PLUGIN}"), || claude(&["plugin", "enable", PLUGIN]).map(drop));
        }
    }
    for command in other_booking_hooks(&paths.claude) {
        plan.notes.push(format!(
            "Another hook already books jobs: `{command}` in {}. Remove it before the plugin is used: with both, every job is booked twice.",
            paths.claude.join("settings.json").display()
        ));
    }
    if !on_path() {
        plan.notes.push("`cc-hw` is not on the PATH of this shell. The hooks do nothing until it is: `make install`, or `cargo install`.".to_string());
    }
    if plan.steps.iter().any(|s| s.what.starts_with("claude plugin")) {
        plan.notes.push("Running sessions get the hooks with `/reload-plugins` or a restart.".to_string());
    }
    plan
}

/// What `uninstall` would change.
pub fn uninstall(paths: &Paths, keep_data: bool) -> Plan {
    let mut plan = Plan::default();
    let rt = Rt::new(paths.clone());
    if paths.run.exists() {
        match rt.open(crate::commands::PATIENCE) {
            Ok(st) => {
                let running: Vec<&str> = st.jobs.iter().filter(|j| j.is(Phase::Running) || j.is(Phase::Granted)).map(|j| j.what.as_str()).collect();
                if !running.is_empty() {
                    plan.refused = Some(format!("{} jobs still run ({}). Wait for them, or stop them in their sessions; then uninstall.", running.len(), running.join(", ")));
                    return plan;
                }
            }
            Err(err) => {
                plan.refused = Some(format!("the state could not be read: {err}"));
                return plan;
            }
        }
    }
    let known = registered();
    if known.installed {
        plan.step(format!("claude plugin uninstall {PLUGIN}"), || claude(&["plugin", "uninstall", PLUGIN]).map(drop));
    }
    if known.marketplace {
        plan.step(format!("claude plugin marketplace remove {MARKETPLACE}"), || claude(&["plugin", "marketplace", "remove", MARKETPLACE]).map(drop));
    }
    if !known.asked {
        plan.notes.push(format!("Claude Code (`claude`) was not found or did not answer. If the plugin is installed: `claude plugin uninstall {PLUGIN}`."));
    }
    let unit = unit_dir().join(&paths.slice);
    if unit.exists() {
        plan.step(format!("remove {}", unit.display()), move || {
            std::fs::remove_file(&unit).map_err(|e| e.to_string())?;
            // The directories are removed when cc-hw made them and nothing else is in them.
            for dir in unit.ancestors().skip(1).take(2) {
                let _ = std::fs::remove_dir(dir);
            }
            systemctl(&["daemon-reload"])
        });
    }
    if paths.run.exists() {
        let run = paths.run.clone();
        plan.step(format!("remove {} (bookings, queue, log)", run.display()), move || std::fs::remove_dir_all(&run).map_err(|e| e.to_string()));
    }
    for (file, what) in [(&paths.config, "the config"), (&paths.history, "what jobs took in earlier runs")] {
        if !file.exists() {
            continue;
        }
        if keep_data {
            plan.notes.push(format!("Kept: {} ({what}).", file.display()));
            continue;
        }
        let file = file.clone();
        plan.step(format!("remove {} ({what})", file.display()), move || {
            std::fs::remove_file(&file).map_err(|e| e.to_string())?;
            if let Some(dir) = file.parent() {
                let _ = std::fs::remove_dir(dir);
            }
            Ok(())
        });
    }
    plan.notes.push("The program itself and its completions stay: `make uninstall`, or `cargo uninstall cc-hw`.".to_string());
    plan
}

/// Whether a shell finds `cc-hw`, as the line of the hooks needs it.
pub fn on_path() -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("cc-hw").is_file()))
}

/// Takes over what the `hw` script, or cc-hw on another computer, learned about jobs. What
/// cc-hw already learned itself is kept. Returns (taken over, already known, not readable).
pub fn import(paths: &Paths, file: &Path) -> anyhow::Result<(usize, usize, usize)> {
    let text = std::fs::read_to_string(file)?;
    let old: serde_json::Map<String, Value> = serde_json::from_str(&text)?;
    let mut history = History::load(&paths.history);
    let (mut taken, mut known, mut broken) = (0, 0, 0);
    for (key, value) in old {
        if history.entries.contains_key(&key) {
            known += 1;
            continue;
        }
        match serde_json::from_value::<Entry>(value) {
            Ok(entry) if !entry.seconds.is_empty() || !entry.ram.is_empty() || !entry.peak.is_empty() => {
                history.entries.insert(key, entry);
                taken += 1;
            }
            _ => broken += 1,
        }
    }
    if taken > 0 {
        history.save(&paths.history)?;
    }
    Ok((taken, known, broken))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;
    use crate::decide::expected;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cc-hw-test-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn what_claude_code_knows() {
        let marketplaces = r#"[{"name": "other"}, {"name": "claude-hw-sharing", "source": "github"}]"#;
        let plugins = r#"[{"id": "x@builtin", "enabled": true}, {"id": "cc-hw@claude-hw-sharing", "version": "0.1.0", "enabled": false}]"#;
        let known = registered_from(marketplaces, plugins);
        assert_eq!(known, Registered { asked: true, marketplace: true, installed: true, enabled: false, version: "0.1.0".into() });
        assert_eq!(registered_from("[]", "not json"), Registered { asked: true, ..Default::default() });
    }

    #[test]
    fn a_second_booking_hook_is_seen() {
        let dir = dir("hooks");
        let settings = r#"{"hooks": {"PreToolUse": [
            {"matcher": "Bash|Monitor", "hooks": [{"type": "command", "command": "/opt/scripts/hw hook 60"}, {"type": "command", "command": "echo hook"}]},
            {"matcher": "Edit", "hooks": [{"type": "command", "command": "/opt/scripts/hw hook"}]},
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "show hook hw"}]}
        ]}}"#;
        std::fs::write(dir.join("settings.json"), settings).unwrap();
        assert_eq!(other_booking_hooks(&dir), ["/opt/scripts/hw hook 60"]);
        assert!(other_booking_hooks(&dir.join("nothing")).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_numbers_are_taken_over() {
        let dir = dir("import");
        let mut paths = Paths::new();
        paths.history = dir.join("state/history.json");
        History::record(&paths.history, "p|make", 30.0, Some(&crate::Take::new(2.0, 4.0, 0.0, 0.0))).unwrap();
        let old = r#"{
            "p|make": {"seconds": [99], "ram": [9.0]},
            "p|cargo build": {"seconds": [87, 69], "peak": [2.5, 2.2, 1.9]},
            "p|pytest": {"seconds": [12], "ram": [0.4], "cpu": [3.1], "gpu": [0], "vram": [0], "later": true},
            "p|only time": {"seconds": [5]},
            "p|empty": {},
            "p|wrong": [1, 2]
        }"#;
        std::fs::write(dir.join("old.json"), old).unwrap();
        assert_eq!(import(&paths, &dir.join("old.json")).unwrap(), (3, 1, 2));
        let history = History::load(&paths.history);
        assert_eq!(history.get("p|make").unwrap().seconds, [30.0], "what cc-hw learned itself stays");
        assert_eq!(history.get("p|pytest").unwrap().cpu, [3.1]);
        // Numbers that were measured with the file cache in them are an upper limit, not a measurement.
        let peak = history.get("p|cargo build").unwrap();
        assert!(peak.ram.is_empty() && peak.peak == [2.5, 2.2, 1.9]);
        let rt = Rt::new(paths.clone());
        let take = expected(Kind::Build, Some("p|cargo build"), Some(peak), &history, &rt.ctx());
        assert!(take.ram <= 2.5 * 1.15 + 0.01 && take.ram > 0.0, "{}", take.ram);
        // A second import changes nothing, and the old file is as it was.
        assert_eq!(import(&paths, &dir.join("old.json")).unwrap(), (0, 4, 2));
        assert_eq!(std::fs::read_to_string(dir.join("old.json")).unwrap(), old);
        assert!(import(&paths, &dir.join("missing.json")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
