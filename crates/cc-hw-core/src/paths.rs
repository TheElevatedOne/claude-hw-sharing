//! Where cc-hw keeps its files. Every place can be moved with a variable, which the tests use.

use std::path::PathBuf;

pub const SLICE: &str = "cchw.slice";

#[derive(Clone, Debug)]
pub struct Paths {
    /// Jobs, queue and answers of all sessions; gone after a restart of the computer.
    pub run: PathBuf,
    /// What earlier runs took.
    pub history: PathBuf,
    pub config: PathBuf,
    /// The directory of Claude Code, where its sessions are listed.
    pub claude: PathBuf,
    /// The systemd slice all jobs run in. No dash: a dash in a slice name means a sub-slice.
    pub slice: String,
    pub sys: PathBuf,
    pub proc: PathBuf,
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    var("HOME").unwrap_or_else(|| PathBuf::from("/"))
}

pub fn uid() -> u32 {
    // SAFETY: getuid has no arguments and cannot fail.
    unsafe { libc::getuid() }
}

pub fn runtime_dir() -> Option<PathBuf> {
    var("XDG_RUNTIME_DIR").or_else(|| {
        let dir = PathBuf::from(format!("/run/user/{}", uid()));
        dir.is_dir().then_some(dir)
    })
}

impl Paths {
    pub fn new() -> Paths {
        let home = home();
        let run = var("CC_HW_RUN_DIR").unwrap_or_else(|| match runtime_dir() {
            Some(dir) => dir.join("cc-hw"),
            None => std::env::temp_dir().join(format!("cc-hw-{}", uid())),
        });
        let state = var("CC_HW_STATE_DIR").unwrap_or_else(|| {
            var("XDG_STATE_HOME").unwrap_or_else(|| home.join(".local/state")).join("cc-hw")
        });
        let config = var("CC_HW_CONFIG").unwrap_or_else(|| {
            var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")).join("cc-hw/config.toml")
        });
        Paths {
            run,
            history: state.join("history.json"),
            config,
            claude: var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
            slice: std::env::var("CC_HW_SLICE").ok().filter(|s| s.ends_with(".slice")).unwrap_or_else(|| SLICE.into()),
            sys: var("CC_HW_SYS").unwrap_or_else(|| PathBuf::from("/sys")),
            proc: PathBuf::from("/proc"),
        }
    }
}

impl Default for Paths {
    fn default() -> Self {
        Paths::new()
    }
}
