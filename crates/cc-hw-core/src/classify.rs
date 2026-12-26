//! Tells what a shell command line starts: a build, a test, a game, a GPU program, an emulator,
//! or nothing heavy. Only heavy commands are jobs; everything else passes the hook at once.

use std::collections::HashMap;

use crate::Kind;
use crate::shell::split;
use crate::util::{is_word, words as word_runs};

/// A heavy program a command line starts.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub kind: Kind,
    /// The command as sessions see it, without secrets, at most 70 characters.
    pub label: String,
    /// What earlier runs are remembered by: the program and what it does, e.g. `cargo build`.
    pub key: String,
    /// A pattern for `pgrep -f` when the program does not run below the shell (Steam, libvirt).
    pub outside: Option<String>,
}

/// Programs that only start another one.
const WRAPPERS: &[&str] = &[
    "time", "nohup", "setsid", "exec", "command", "builtin", "stdbuf", "nice", "ionice", "chrt", "taskset", "timeout", "env", "sudo",
    "xvfb-run", "dbus-run-session", "uwsm-app", "systemd-run", "unbuffer", "xargs", "mangohud", "gamemoderun", "uv", "uvx", "poetry",
    "pipx", "npx", "bunx", "strace", "catch", "eval",
];

/// program: (subcommands that build, subcommands that test)
const VERBS: &[(&str, &str, &str)] = &[
    ("cargo", "build b check c clippy run r install bench doc ndk package publish rustc tauri zigbuild xwin fix apk", "test t nextest llvm-cov miri"),
    ("meson", "compile install", "test"),
    ("dotnet", "build publish pack run msbuild", "test"),
    ("go", "build install run vet generate", "test"),
    ("flutter", "build run drive", "test"),
    ("dart", "compile", "test"),
    ("zig", "build build-exe build-lib", "test"),
    ("swift", "build run", "test"),
    ("nix", "build", ""),
    ("stack", "build", "test"),
    ("cabal", "build", "test"),
    ("docker", "build buildx", ""),
    ("podman", "build", ""),
    ("buildah", "build bud", ""),
    ("pkgctl", "build", ""),
    ("wasm-pack", "build", "test"),
    ("trunk", "build", ""),
];

const BUILDERS: &[&str] = &[
    "make", "gmake", "ninja", "samu", "gradle", "gradlew", "mvn", "mvnw", "ant", "sbt", "bazel", "bazelisk", "scons", "xmake", "pio",
    "platformio", "idf.py", "west", "makepkg", "msbuild", "analyzeHeadless", "jadx", "extra-x86_64-build",
];
const TESTERS: &[&str] = &["pytest", "py.test", "tox", "nox", "ctest", "vitest", "jest"];
const NODE: &[&str] = &["npm", "pnpm", "yarn", "bun", "vite", "webpack", "next", "playwright", "tsc"];
const IDLE_TARGETS: &[&str] = &["clean", "distclean", "cleandead", "format", "fmt", "uninstall"];
/// A first argument of a script that says it only looks or stops.
const SCRIPT_IDLES: &[&str] = &[
    "stop", "status", "pid", "setup", "perf", "wait", "shot", "screenshot", "pad", "log", "logs", "help", "list", "ls", "clean", "kill",
    "info", "show", "x", "key", "click", "collect", "restore", "backup", "attach", "version", "config",
];
const SCRIPT_BUILDS: &[&str] = &["build", "release", "debug", "package", "dist", "install"];
const WINE_TOOLS: &[&str] = &["reg", "regedit", "winecfg", "wineboot", "winepath", "cmd", "msiexec"];

/// Scripts are read this deep, and at most this many of them for one command.
const DEPTH: usize = 3;
const SCRIPTS: usize = 20;
const SCRIPT_BYTES: usize = 120_000;

/// `--help`, `-n`, `tasks`: arguments that say the program only tells something.
fn not_a_job(arg: &str) -> bool {
    const LONG: &[&str] = &["help", "version", "stop", "status", "dry-run", "printsrcinfo", "geninteg", "verifysource", "packagelist", "nobuild"];
    if let Some(option) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) {
        if LONG.contains(&option) {
            return true;
        }
    }
    matches!(arg, "-h" | "-V" | "-n" | "tasks" | "projects" | "properties" | "dependencies" | "help" | "version")
}

/// Programs that are run for the GPU: AI servers and training.
fn gpu_app(name: &str) -> bool {
    if matches!(name, "accelerate" | "torchrun" | "deepspeed" | "comfyui" | "invokeai-web" | "koboldcpp" | "llama-server" | "llama-cli" | "webui.sh" | "webui-user.sh") {
        return true;
    }
    if let Some(rest) = name.strip_prefix("sd-webui") {
        return rest.chars().all(|c| is_word(c) || c == '-');
    }
    let Some(stem) = name.strip_suffix(".py") else { return false };
    if matches!(stem, "launch" | "webui") {
        return true;
    }
    if let Some(rest) = stem.strip_prefix("kohya_gui") {
        if rest.chars().all(is_word) {
            return true;
        }
    }
    // `train.py`, `sdxl_train.py`, `train_network.py`: word characters, `train`, then nothing or `_more`.
    let mut from = 0;
    while let Some(at) = stem[from..].find("train") {
        let (before, after) = (&stem[..from + at], &stem[from + at + 5..]);
        if before.chars().all(is_word) && (after.is_empty() || after.len() > 1 && after.starts_with('_') && after.chars().all(is_word)) {
            return true;
        }
        from += at + 1;
    }
    false
}

fn python(name: &str) -> bool {
    name.strip_prefix("python").is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

/// `a/./b/../c` as `a/c`.
fn normalize(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if absolute => {}
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".into()
    } else {
        joined
    }
}

fn join(cwd: &str, path: &str) -> String {
    if path.starts_with('/') { path.to_string() } else { format!("{}/{path}", cwd.trim_end_matches('/')) }
}

fn expand_home(word: String) -> String {
    if word == "~" || word.starts_with("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return format!("{}{}", home.to_string_lossy(), &word[1..]);
        }
    }
    word
}

/// True when the text has `needle` at the start of an argument, followed by the end of a word.
fn has_option(rest: &str, needle: &str) -> bool {
    rest.split(' ').any(|arg| arg.strip_prefix(needle).is_some_and(|after| !after.chars().next().is_some_and(is_word)))
}

/// The id of the game in `steam -applaunch 123` or `steam://rungameid/123`.
fn steam_game(rest: &str) -> Option<&str> {
    let digits = |text: &'_ str| -> usize { text.bytes().take_while(u8::is_ascii_digit).count() };
    let mut best: Option<(usize, &str)> = None;
    for (at, _) in rest.match_indices("-applaunch") {
        let after = &rest[at + 10..];
        let trimmed = after.trim_start();
        if trimmed.len() < after.len() && digits(trimmed) > 0 && best.is_none_or(|(b, _)| at < b) {
            let start = rest.len() - trimmed.len();
            best = Some((at, &rest[start..start + digits(trimmed)]));
        }
    }
    for (at, _) in rest.match_indices("steam://") {
        let after = &rest[at + 8..];
        for verb in ["rungameid/", "run/", "launch/"] {
            if let Some(id) = after.strip_prefix(verb) {
                if digits(id) > 0 && best.is_none_or(|(b, _)| at < b) {
                    let start = rest.len() - id.len();
                    best = Some((at, &rest[start..start + digits(id)]));
                }
            }
        }
    }
    best.map(|(_, id)| id)
}

/// (options, verb, domain) of a virsh command line.
pub fn virsh(args: &[String]) -> (Vec<String>, String, String) {
    const WITH_VALUE: &[&str] = &["-c", "-d", "-l", "-e", "-k", "-K", "--connect", "--debug", "--log", "--escape", "--keepalive-interval", "--keepalive-count"];
    let mut options = Vec::new();
    let mut at = 0;
    while at < args.len() && args[at].starts_with('-') {
        options.push(args[at].clone());
        at += 1;
        if WITH_VALUE.contains(&options[options.len() - 1].as_str()) && at < args.len() {
            options.push(args[at].clone());
            at += 1;
        }
    }
    let verb = args.get(at).cloned().unwrap_or_default();
    let domain = args.iter().skip(at + 1).find(|a| !a.starts_with('-')).cloned().unwrap_or_default();
    (options, verb, domain)
}

pub struct Classifier<'a> {
    /// Patterns of the config for programs that are not known here.
    rules: &'a [(regex_lite::Regex, Kind)],
    /// The scripts that were read, with their first argument: scripts that call each other
    /// must not take forever.
    opened: Vec<(String, String)>,
}

/// Every heavy program a command line starts.
pub fn classify(command: &str, cwd: &str, rules: &[(regex_lite::Regex, Kind)]) -> Vec<Found> {
    Classifier { rules, opened: Vec::new() }.classify(command, cwd, 0)
}

/// What a command line is booked as: the heaviest kind of what it starts.
pub fn pick(found: Vec<Found>) -> Option<Found> {
    let mut best: Option<Found> = None;
    for job in found {
        if best.as_ref().is_none_or(|b| job.kind.rank() < b.kind.rank()) {
            best = Some(job);
        }
    }
    best
}

/// `HW_FORCE=1` in front of a command skips the check.
pub fn forced(command: &str) -> bool {
    command.match_indices("HW_FORCE=1").any(|(at, text)| {
        let before = command[..at].chars().next_back();
        let after = command[at + text.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

impl Classifier<'_> {
    fn classify(&mut self, command: &str, cwd: &str, depth: usize) -> Vec<Found> {
        let mut jobs = Vec::new();
        let mut env: HashMap<String, String> = HashMap::new();
        let mut cwd = cwd.to_string();
        for mut words in split(command) {
            // VAR=value in front of the command.
            while words.first().is_some_and(|w| assignment(w)) {
                let word = words.remove(0);
                let (name, value) = word.split_once('=').unwrap_or((&word, ""));
                env.insert(name.to_string(), expand(value, &env));
                jobs.extend(self.nested(value, &cwd, depth));
            }
            // A command kept in a variable.
            if words.first().is_some_and(|w| w.starts_with('$')) {
                let mut head: Vec<String> = expand(&words[0], &env).split_whitespace().map(str::to_string).collect();
                head.extend(words.drain(1..));
                words = head;
            }
            let mut words: Vec<String> = words.iter().map(|w| expand_home(expand(w, &env))).collect();
            for word in &words {
                jobs.extend(self.nested(word, &cwd, depth));
            }
            let mut skip = 0;
            while skip < words.len() && (WRAPPERS.contains(&basename(&words[skip])) || wrapper_argument(&words[skip])) {
                if words[skip] == "run" && words.len() - skip == 1 {
                    break;
                }
                skip += 1;
            }
            words.drain(..skip);
            if words.is_empty() {
                continue;
            }
            if words[0] == "cd" && words.len() > 1 {
                cwd = normalize(&join(&cwd, &words[1]));
                continue;
            }
            let mut name = basename(&words[0]).to_string();
            if matches!(name.as_str(), "bash" | "sh" | "zsh" | "dash") && words.len() > 1 {
                let option = &words[1];
                if option.len() >= 2 && option.starts_with('-') && option.ends_with('c') && option[1..option.len() - 1].chars().all(is_word) && words.len() > 2 {
                    if depth < DEPTH {
                        jobs.extend(self.classify(&words[2].clone(), &cwd, depth + 1));
                    }
                    continue;
                }
                if words[1..].iter().any(|w| w == "-n") {
                    continue; // only a syntax check
                }
                let script: Vec<String> = words[1..].iter().filter(|w| !w.starts_with('-')).cloned().collect();
                if !script.is_empty() {
                    words = script;
                }
                name = basename(&words[0]).to_string();
            }
            if name == "hyprctl" {
                for inner in exec_cmds(&words.join(" ")) {
                    jobs.extend(self.classify(&inner, &cwd, depth + 1));
                }
                continue;
            }
            if let Some((kind, verb, outside)) = self.heavy(&name, &words, &cwd, depth) {
                let mut text = name.clone();
                for word in words[1..].iter().filter(|w| !secret(w)) {
                    text.push(' ');
                    text.push_str(word);
                }
                if text.chars().count() > 70 {
                    text = text.chars().take(67).collect::<String>() + "…";
                }
                jobs.push(Found { kind, label: text, key: format!("{name} {verb}").trim().to_string(), outside });
            }
        }
        jobs
    }

    /// Jobs in a command substitution inside a word.
    fn nested(&mut self, word: &str, cwd: &str, depth: usize) -> Vec<Found> {
        let mut out = Vec::new();
        if depth >= DEPTH || !(word.contains("$(") || word.contains('`')) {
            return out;
        }
        let mut at = 0;
        while at < word.len() {
            let rest = &word[at..];
            if rest.starts_with("$(") {
                // Up to the last closing bracket.
                if let Some(end) = rest.rfind(')').filter(|end| *end > 2) {
                    out.extend(self.classify(&rest[2..end], cwd, depth + 1));
                    at += end + 1;
                    continue;
                }
            }
            if let Some(inner) = rest.strip_prefix('`') {
                if let Some(end) = inner.char_indices().skip(1).find(|(_, c)| *c == '`').map(|(i, _)| i) {
                    out.extend(self.classify(&inner[..end], cwd, depth + 1));
                    at += end + 2;
                    continue;
                }
            }
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
        out
    }

    /// (kind, what it does, pattern for a program outside of the shell) when a program is heavy.
    fn heavy(&mut self, name: &str, words: &[String], cwd: &str, depth: usize) -> Option<(Kind, String, Option<String>)> {
        let args = &words[1..];
        let rest = args.join(" ");
        let plain: Vec<&str> = args.iter().map(String::as_str).filter(|a| !option_like(a)).collect();
        let verb = plain.first().copied().unwrap_or("");
        if !self.rules.is_empty() {
            let line = format!("{cwd} {name} {rest}");
            if let Some((_, kind)) = self.rules.iter().find(|(pattern, _)| pattern.is_match(&line)) {
                return Some((*kind, verb.to_string(), None));
            }
        }
        if let Some(game) = steam_game(&rest) {
            return matches!(name, "steam" | "xdg-open").then(|| (Kind::Game, game.to_string(), Some(format!("SteamLaunch AppId={game}"))));
        }
        if args.iter().take(3).any(|a| not_a_job(a)) {
            return None;
        }
        if let Some((_, build, test)) = VERBS.iter().find(|(program, _, _)| *program == name) {
            return if verb.is_empty() {
                None
            } else if build.split(' ').any(|v| v == verb) {
                Some((Kind::Build, verb.to_string(), None))
            } else if test.split(' ').any(|v| v == verb) {
                Some((Kind::Test, verb.to_string(), None))
            } else {
                None
            };
        }
        if name == "cmake" {
            return args.iter().any(|a| a == "--build").then(|| (Kind::Build, "--build".to_string(), None));
        }
        if BUILDERS.contains(&name) {
            if name == "ninja" && args.iter().any(|a| a == "-t") || name == "makepkg" && makepkg_only_prepares(&rest) {
                return None;
            }
            if !plain.is_empty() && plain.iter().all(|p| IDLE_TARGETS.contains(p)) {
                return None;
            }
            let tasks: Vec<&str> = plain.iter().copied().filter(|p| !p.contains('/')).take(2).collect();
            let testing = !tasks.is_empty()
                && tasks.iter().all(|t| {
                    let t = t.to_lowercase();
                    t.contains("test") || t.contains("check") || t.contains("lint")
                });
            return Some((if testing { Kind::Test } else { Kind::Build }, tasks.join(" "), None));
        }
        if NODE.contains(&name) {
            let target = if verb == "run" && plain.len() > 1 { plain[1] } else { verb };
            if target.starts_with("test") {
                return Some((Kind::Test, target.to_string(), None));
            }
            return target.starts_with("build").then(|| (Kind::Build, target.to_string(), None));
        }
        if TESTERS.contains(&name) || python(name) && ["-m pytest", "-m unittest", "-m tox"].iter().any(|m| has_word_after(&rest, m)) {
            return Some((Kind::Test, if rest.contains("pytest") { "pytest".into() } else { String::new() }, None));
        }
        if python(name) {
            let file = basename(verb);
            return gpu_app(file).then(|| (Kind::Gpu, file.to_string(), None));
        }
        if gpu_app(name) || name == "blender" && (has_option(&rest, "-b") || has_option(&rest, "--background")) {
            return Some((Kind::Gpu, String::new(), None));
        }
        if name == "virsh" {
            // The machine runs below libvirtd until it is shut down or saved.
            let (_, action, domain) = virsh(args);
            return matches!(action.as_str(), "start" | "restore" | "create").then(|| {
                let outside = if action == "start" { format!("guest={domain},") } else { "name guest=".to_string() };
                (Kind::Emulator, "start".to_string(), Some(outside))
            });
        }
        if name == "emulator" && android_device(&rest) || name.starts_with("qemu-system") || name == "quickemu" {
            return Some((Kind::Emulator, String::new(), None));
        }
        if matches!(name, "gamescope" | "umu-run" | "wine" | "wine64" | "proton") || name.to_lowercase().ends_with(".exe") {
            if word_runs(&rest).any(|w| WINE_TOOLS.contains(&w)) {
                return None;
            }
            return Some((Kind::Game, String::new(), None));
        }
        self.script(words, cwd, depth).map(|(kind, action)| (kind, action, None))
    }

    /// A shell script counts as what it starts, unless its first argument says that it only
    /// looks or stops.
    fn script(&mut self, words: &[String], cwd: &str, depth: usize) -> Option<(Kind, String)> {
        let path = join(cwd, &words[0]);
        let named = path.ends_with(".sh") || path.ends_with(".bash");
        if depth > DEPTH || self.opened.len() >= SCRIPTS || !named && !words[0].contains('/') {
            return None;
        }
        let action = words[1..].iter().find(|a| !a.starts_with('-')).cloned().unwrap_or_default();
        let entry = (path.clone(), action.clone());
        if SCRIPT_IDLES.contains(&action.as_str()) || self.opened.contains(&entry) {
            return None;
        }
        self.opened.push(entry);
        let text = read_start(&path, SCRIPT_BYTES)?;
        if !shell_shebang(&text) && !named {
            return None;
        }
        let found = self.classify(&String::from_utf8_lossy(&text), cwd, depth + 1);
        let mut order: Vec<Kind> = Kind::RANK.into_iter().filter(|k| found.iter().any(|f| f.kind == *k)).collect();
        if SCRIPT_BUILDS.contains(&action.as_str()) {
            order.sort_by_key(|k| !matches!(k, Kind::Build | Kind::Test));
        }
        order.first().map(|kind| (*kind, action))
    }
}

fn read_start(path: &str, most: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = Vec::new();
    file.take(most as u64).read_to_end(&mut text).ok()?;
    Some(text)
}

/// `#!/bin/bash`, `#!/usr/bin/env sh`: a first line that names a shell.
fn shell_shebang(text: &[u8]) -> bool {
    let line = text.split(|b| *b == b'\n').next().unwrap_or(&[]);
    let line = String::from_utf8_lossy(line);
    line.starts_with("#!") && word_runs(&line).any(|w| matches!(w, "sh" | "bash" | "zsh" | "dash"))
}

/// `NAME=` at the start of a word.
fn assignment(word: &str) -> bool {
    let name: String = word.chars().take_while(|c| is_word(*c)).collect();
    !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.is_ascii() && word[name.len()..].starts_with('=')
}

/// What stands between a wrapper and the program it starts: options, numbers and durations
/// (`timeout 60`, `nice -n 10`, `sleep 5m`), `VAR=value`, and the `run` of `uv run`.
fn wrapper_argument(word: &str) -> bool {
    if word.starts_with('-') || word == "run" {
        return true;
    }
    let name: usize = word.chars().take_while(|c| is_word(*c)).map(char::len_utf8).sum();
    if name > 0 && word[name..].starts_with('=') {
        return true;
    }
    let mut chars = word.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    let body = chars.as_str();
    let body = body.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(body);
    body.chars().all(|c| c.is_ascii_digit() || ".,:-".contains(c))
}

/// Arguments that are no targets: options, `VAR=value`, redirections, a single digit.
fn option_like(arg: &str) -> bool {
    if arg.starts_with(['-', '+', '<', '>', '&']) {
        return true;
    }
    let name: usize = arg.chars().take_while(|c| is_word(*c)).map(char::len_utf8).sum();
    if name > 0 && arg[name..].starts_with('=') {
        return true;
    }
    arg.len() == 1 && arg.as_bytes()[0].is_ascii_digit()
}

/// `makepkg -g`, `-o`, `-so`: it only downloads or writes checksums.
fn makepkg_only_prepares(rest: &str) -> bool {
    rest.split(' ').any(|arg| {
        let Some(option) = arg.strip_prefix('-') else { return false };
        let run: String = option.chars().take_while(|c| is_word(*c)).collect();
        run.ends_with(['g', 'o'])
    })
}

/// True when `needle` is in the text and no word character follows it.
fn has_word_after(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(at, _)| !text[at + needle.len()..].chars().next().is_some_and(is_word))
}

/// `-avd name` or `@name` of the Android emulator.
fn android_device(rest: &str) -> bool {
    rest.contains("-avd ") || rest.match_indices('@').any(|(at, _)| rest[at + 1..].chars().next().is_some_and(is_word))
}

fn secret(word: &str) -> bool {
    let word = word.to_lowercase();
    ["token", "secret", "passw", "apikey", "api_key", "api-key"].iter().any(|s| word.contains(s))
}

/// `$NAME` and `${NAME}` replaced by what was set in front of the command or in the environment.
fn expand(word: &str, env: &HashMap<String, String>) -> String {
    if !word.contains('$') {
        return word.to_string();
    }
    let mut out = String::with_capacity(word.len());
    let mut rest = word;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let brace = after.starts_with('{') as usize;
        let name: String = after[brace..].chars().take_while(|c| is_word(*c)).collect();
        if name.is_empty() {
            out.push('$');
            rest = after;
            continue;
        }
        let mut end = brace + name.len();
        if after[end..].starts_with('}') {
            end += 1;
        }
        match env.get(&name).cloned().or_else(|| std::env::var(&name).ok()) {
            Some(value) => out.push_str(&value),
            None => out.push_str(&rest[at..at + 1 + end]),
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// The commands in `exec_cmd("...")` of a Hyprland dispatch.
fn exec_cmds(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("exec_cmd(") {
        rest = &rest[at + 9..];
        let inner = rest.trim_start();
        let Some(body) = inner.strip_prefix(['"', '\'']) else { continue };
        // The shortest text up to a quote that is followed by a comma or the closing bracket.
        let line = body.split('\n').next().unwrap_or("");
        let end = line.char_indices().skip(1).find(|(i, c)| (*c == '"' || *c == '\'') && line[i + 1..].trim_start().starts_with([',', ')']));
        if let Some((end, _)) = end {
            out.push(line[..end].to_string());
            rest = &body[end..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(command: &str) -> Vec<(Kind, String)> {
        classify(command, "/work/app", &[]).into_iter().map(|f| (f.kind, f.key)).collect()
    }

    fn one(command: &str) -> Option<(Kind, String)> {
        pick(classify(command, "/work/app", &[])).map(|f| (f.kind, f.key))
    }

    fn is(command: &str, kind: Kind, key: &str) {
        assert_eq!(one(command), Some((kind, key.to_string())), "{command}");
    }

    fn nothing(command: &str) {
        assert_eq!(one(command), None, "{command}");
    }

    #[test]
    fn plain_commands_are_no_jobs() {
        for command in ["ls -la", "git status", "grep -rn make src", "echo cargo build", "cat Makefile", "cd build", "rm -rf target", "true"] {
            nothing(command);
        }
    }

    #[test]
    fn build_tools_and_their_subcommands() {
        is("cargo build --release", Kind::Build, "cargo build");
        is("cargo +nightly b", Kind::Build, "cargo b");
        is("cargo clippy --workspace", Kind::Build, "cargo clippy");
        is("cargo test -p core", Kind::Test, "cargo test");
        is("cargo nextest run", Kind::Test, "cargo nextest");
        is("make -j8", Kind::Build, "make");
        is("make -C build all", Kind::Build, "make build all");
        is("make check", Kind::Test, "make check");
        is("ninja -C out", Kind::Build, "ninja out");
        is("cmake --build build -j", Kind::Build, "cmake --build");
        is("meson compile -C build", Kind::Build, "meson compile");
        is("meson test -C build", Kind::Test, "meson test");
        is("./gradlew assembleDebug", Kind::Build, "gradlew assembleDebug");
        is("./gradlew testDebugUnitTest", Kind::Test, "gradlew testDebugUnitTest");
        is("mvn package", Kind::Build, "mvn package");
        is("go build ./...", Kind::Build, "go build");
        is("go test ./...", Kind::Test, "go test");
        is("dotnet build -c Release", Kind::Build, "dotnet build");
        is("dotnet test", Kind::Test, "dotnet test");
        is("flutter build apk", Kind::Build, "flutter build");
        is("zig build", Kind::Build, "zig build");
        is("npm run build", Kind::Build, "npm build");
        is("npm test", Kind::Test, "npm test");
        is("pnpm run test:unit", Kind::Test, "pnpm test:unit");
        is("makepkg -sf", Kind::Build, "makepkg");
        is("docker build -t app .", Kind::Build, "docker build");
        is("pytest -x tests", Kind::Test, "pytest");
        is("python3 -m pytest", Kind::Test, "python3 pytest");
        is("python -m unittest discover", Kind::Test, "python");
        is("ctest --output-on-failure", Kind::Test, "ctest");
    }

    #[test]
    fn what_only_tells_or_tidies_does_not_count() {
        for command in [
            "cargo --version",
            "cargo build --help",
            "cargo fmt",
            "cargo clean",
            "cargo metadata",
            "cargo",
            "make clean",
            "make -n all",
            "make --dry-run",
            "ninja -t targets",
            "cmake -S . -B build",
            "./gradlew tasks",
            "gradle --stop",
            "gradle --status",
            "makepkg --printsrcinfo",
            "makepkg -g",
            "makepkg -o",
            "npm install",
            "npm run lint",
            "go mod tidy",
            "docker ps",
            "meson setup build",
            "python3 script.py",
        ] {
            nothing(command);
        }
    }

    #[test]
    fn the_shell_around_a_command() {
        is("cd core && cargo build 2>&1 | tail -3", Kind::Build, "cargo build");
        is("ls; make", Kind::Build, "make");
        is("RUSTFLAGS=-g cargo build", Kind::Build, "cargo build");
        is("bash -c 'cd x && make all'", Kind::Build, "make all");
        is("sh -lc \"ninja\"", Kind::Build, "ninja");
        is("out=$(cargo test 2>&1)", Kind::Test, "cargo test");
        is("echo \"$(make all)\"", Kind::Build, "make all");
        is("echo `cargo build`", Kind::Build, "cargo build");
        is("B=make; $B all", Kind::Build, "make all");
        is("CMD='cargo test'\n$CMD --lib", Kind::Test, "cargo test");
        is("cat > x.txt <<EOF\ncargo build\nEOF\nmake", Kind::Build, "make");
        nothing("cat <<EOF\ncargo build\nmake\nEOF");
        nothing("bash -n build.sh");
        nothing("echo 'cargo build'");
        nothing("git commit -m 'make it work'");
    }

    #[test]
    fn wrappers_are_looked_through() {
        for command in [
            "timeout 600 make",
            "nice -n 10 make",
            "env CC=clang make",
            "time make",
            "nohup make &",
            "sudo make",
            "stdbuf -oL make",
            "xvfb-run -a make",
            "systemd-run --user --scope make",
            "taskset -c 0-3 make",
            "command make",
        ] {
            is(command, Kind::Build, "make");
        }
        is("npx vitest run", Kind::Test, "vitest");
        is("uv run pytest", Kind::Test, "pytest");
        is("xargs make", Kind::Build, "make");
    }

    #[test]
    fn games_gpu_programs_and_emulators() {
        is("gamescope -w 1920 -- ./game", Kind::Game, "gamescope");
        is("umu-run Game.exe", Kind::Game, "umu-run");
        is("wine setup.exe", Kind::Game, "wine");
        is("./Game.EXE -windowed", Kind::Game, "Game.EXE");
        nothing("wine reg add HKCU");
        nothing("wine winecfg");
        nothing("wineboot -u");
        assert_eq!(
            pick(classify("steam -applaunch 632360", "/", &[])),
            Some(Found { kind: Kind::Game, label: "steam -applaunch 632360".into(), key: "steam 632360".into(), outside: Some("SteamLaunch AppId=632360".into()) })
        );
        is("xdg-open steam://rungameid/632360", Kind::Game, "xdg-open 632360");
        nothing("echo steam://run/5");
        is("python train.py --epochs 3", Kind::Gpu, "python train.py");
        is("python3 scripts/train_network.py", Kind::Gpu, "python3 train_network.py");
        is("python launch.py", Kind::Gpu, "python launch.py");
        nothing("python trainer.py");
        is("accelerate launch x.py", Kind::Gpu, "accelerate");
        is("llama-server -m model.gguf", Kind::Gpu, "llama-server");
        is("./webui.sh", Kind::Gpu, "webui.sh");
        is("blender -b scene.blend -a", Kind::Gpu, "blender");
        nothing("blender scene.blend");
        is("emulator -avd Pixel_7 -no-window", Kind::Emulator, "emulator");
        is("emulator @Pixel_7", Kind::Emulator, "emulator");
        nothing("emulator -list-avds");
        is("qemu-system-x86_64 -m 4G disk.img", Kind::Emulator, "qemu-system-x86_64");
        is("quickemu --vm win.conf", Kind::Emulator, "quickemu");
        assert_eq!(pick(classify("virsh -c qemu:///system start win11", "/", &[])).unwrap().outside.as_deref(), Some("guest=win11,"));
        nothing("virsh list --all");
        nothing("virsh shutdown win11");
    }

    #[test]
    fn the_heaviest_kind_is_booked() {
        assert_eq!(all("cargo build && cargo test"), vec![(Kind::Build, "cargo build".into()), (Kind::Test, "cargo test".into())]);
        is("cargo test; cargo build", Kind::Build, "cargo build");
        is("make && gamescope ./game", Kind::Game, "gamescope");
    }

    #[test]
    fn labels_hide_secrets_and_stay_short() {
        let found = pick(classify("cargo build --token=abc123 --release API_KEY=x", "/", &[])).unwrap();
        assert_eq!(found.label, "cargo build --release");
        let long = format!("make {}", "target ".repeat(30));
        let found = pick(classify(&long, "/", &[])).unwrap();
        assert_eq!(found.label.chars().count(), 68);
        assert!(found.label.ends_with('…'));
    }

    #[test]
    fn skipping_the_check() {
        assert!(forced("HW_FORCE=1 cargo build"));
        assert!(forced("cd x && HW_FORCE=1 make"));
        assert!(!forced("XHW_FORCE=1 make"));
        assert!(!forced("HW_FORCE=10 make"));
        assert!(!forced("make"));
    }

    #[test]
    fn programs_from_the_config() {
        let rules = vec![(regex_lite::Regex::new(r"/work/sim .*\bmy-sim\b").unwrap(), Kind::Gpu)];
        let found = pick(classify("my-sim run --fast", "/work/sim", &rules)).unwrap();
        assert_eq!((found.kind, found.key.as_str()), (Kind::Gpu, "my-sim run"));
        assert_eq!(pick(classify("my-sim run", "/work/other", &rules)), None);
    }

    /// A directory with scripts for one test.
    fn scripts(files: &[(&str, &str)]) -> String {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cc-hw-test-scripts-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        dir.to_string_lossy().into_owned()
    }

    #[test]
    fn a_script_counts_as_what_it_starts() {
        let dir = scripts(&[
            ("build.sh", "#!/bin/bash\nset -e\ncmake --build build\n"),
            ("rig.sh", "#!/bin/sh\ncase $1 in start) gamescope ./game ;; esac\nmake assets\n"),
            ("tool", "#!/usr/bin/env bash\ncargo test\n"),
            ("notes.txt", "cargo build\n"),
            ("fish.fish", "#!/usr/bin/fish\ncargo build\n"),
            ("plain.sh", "echo hello\n"),
        ]);
        let run = |command: &str| pick(classify(command, &dir, &[])).map(|f| (f.kind, f.key));
        assert_eq!(run("./build.sh"), Some((Kind::Build, "build.sh".into())));
        assert_eq!(run("bash build.sh --fast"), Some((Kind::Build, "build.sh".into())));
        assert_eq!(run("./rig.sh start"), Some((Kind::Game, "rig.sh start".into())));
        // Its first argument says that it only looks or stops.
        for idle in ["stop", "status", "screenshot", "logs"] {
            assert_eq!(run(&format!("./rig.sh {idle}")), None);
        }
        // `build` as first argument: the build in it counts, not the game.
        assert_eq!(run("./rig.sh build"), Some((Kind::Build, "rig.sh build".into())));
        assert_eq!(run("./tool"), Some((Kind::Test, "tool".into())));
        assert_eq!(run("./notes.txt"), None);
        assert_eq!(run("./fish.fish"), None);
        assert_eq!(run("./plain.sh"), None);
        assert_eq!(run("./missing.sh"), None);
        // Without a path it is a program, not a file here.
        assert_eq!(run("tool"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scripts_are_read_four_levels_deep_and_at_most_twenty() {
        let mut files: Vec<(String, String)> = (0..6).map(|n| (format!("s{n}.sh"), format!("./s{}.sh\n", n + 1))).collect();
        files.push(("s6.sh".into(), "make\n".into()));
        files.push(("loop.sh".into(), "./loop.sh\n./loop.sh again\n".into()));
        files.push(("many.sh".into(), (0..30).map(|n| format!("./m{n}.sh\n")).collect()));
        for n in 0..30 {
            files.push((format!("m{n}.sh"), if n == 25 { "make\n".into() } else { "true\n".into() }));
        }
        let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let dir = scripts(&files);
        let run = |command: &str| pick(classify(command, &dir, &[])).map(|f| f.kind);
        assert_eq!(run("./s3.sh"), Some(Kind::Build), "s3 to s6 are four files");
        assert_eq!(run("./s2.sh"), None, "five levels are too deep");
        assert_eq!(run("./loop.sh"), None, "a script that calls itself ends");
        assert_eq!(run("./many.sh"), None, "the build is in the 27th file");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hyprland_dispatch() {
        is(r#"hyprctl dispatch 'hl.dsp.exec_cmd("gamescope -f -- ./game", { workspace = "1 silent" })'"#, Kind::Game, "gamescope");
        nothing("hyprctl clients");
    }

    #[test]
    fn paths_are_tidied() {
        assert_eq!(normalize("/a/./b/../c//d/"), "/a/c/d");
        assert_eq!(normalize("/../x"), "/x");
        assert_eq!(normalize("a/../.."), "..");
        assert_eq!(join("/w/", "x"), "/w/x");
        assert_eq!(join("/w", "/abs"), "/abs");
    }
}
