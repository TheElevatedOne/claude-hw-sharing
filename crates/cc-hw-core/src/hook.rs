//! The hook of Claude Code. It sees every shell command of every session before it runs.
//!
//! Whatever happens in here, the session goes on: an error is written to the log and the command
//! runs as if there were no hook.

use std::io::Read;

use crate::classify::{classify, forced, pick};
use crate::config::File;
use crate::paths::Paths;

/// Writes a line to `errors.log` in the state directory.
pub fn log(paths: &Paths, text: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(&paths.run);
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(paths.run.join("errors.log")) {
        let _ = writeln!(file, "{:.0} {text}", crate::util::now());
    }
}

/// Runs the hook: reads the hook input from stdin and prints the answer, if there is one.
/// `patience`: seconds a job may wait in here when room is expected by then.
pub fn run(patience: u64) {
    let paths = Paths::new();
    let for_panic = paths.clone();
    std::panic::set_hook(Box::new(move |info| log(&for_panic, &format!("panic: {info}"))));
    match std::panic::catch_unwind(|| answer(&paths, patience)) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => log(&paths, &format!("{err:#}")),
        Err(_) => {}
    }
}

fn answer(paths: &Paths, _patience: u64) -> anyhow::Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let data: serde_json::Value = serde_json::from_str(&input)?;
    if data["hook_event_name"] == "PostToolUse" {
        return Ok(());
    }
    let command = data["tool_input"]["command"].as_str().unwrap_or("");
    if command.is_empty() || forced(command) {
        return Ok(());
    }
    let cwd = data["cwd"].as_str().map(str::to_string).unwrap_or_else(|| crate::paths::home().to_string_lossy().into_owned());
    let (file, _) = File::load(&paths.config);
    let Some(_job) = pick(classify(command, &cwd, &file.rules())) else { return Ok(()) };
    Ok(())
}
