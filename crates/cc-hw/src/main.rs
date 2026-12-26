//! cc-hw: the command line and the hook.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "cc-hw",
    version,
    about = "Claude Code sessions share the RAM, CPU threads and GPU of one computer",
    long_about = "Claude Code sessions share the RAM, CPU threads and GPU of one computer.\n\n\
        A hook books RAM, CPU threads, GPU time and VRAM for every build, test, game, emulator and GPU \
        job of every session. Jobs run side by side while the bookings fit; what does not fit waits. \
        Without a command, cc-hw shows the status."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Free RAM, load, GPU, what is booked, which session runs what, who waits
    Status,
    /// Block until the job that was refused can start (run it in background)
    Wait,
    /// Nobody else starts jobs meanwhile, e.g. to measure frame times (at most 20 minutes)
    Quiet {
        minutes: u32,
        /// What is measured
        #[arg(required = true)]
        what: Vec<String>,
    },
    /// Announce a job the hook cannot see
    Claim {
        /// build, test, game, gpu or emulator (also for virtual machines)
        kind: String,
        minutes: u32,
        /// What runs; a last word such as 8G is the RAM it takes
        #[arg(required = true)]
        what: Vec<String>,
    },
    /// More RAM for jobs than the cap, for a session that runs alone; the user is asked first
    More {
        /// GB of RAM all jobs together may take, e.g. 20 or 20G
        gb: String,
        minutes: u32,
        #[arg(required = true)]
        why: Vec<String>,
    },
    /// Give up quiet, claims and the place in the queue; `done ram` gives back the extra RAM
    Done {
        #[arg(value_parser = ["ram"])]
        what: Option<String>,
    },
    /// The hook of Claude Code: reads the hook input on stdin
    Hook {
        /// Seconds a job may wait in the hook when room is expected by then
        seconds: Option<u64>,
    },
    /// Set up the RAM cap, the config and the Claude Code plugin; shows what it changes first
    Install {
        /// Only show what would change
        #[arg(long)]
        dry_run: bool,
        /// Do not ask before changing
        #[arg(long, short)]
        yes: bool,
        /// Take the plugin from this checkout and not from GitHub
        #[arg(long, value_name = "DIR")]
        from: Option<PathBuf>,
    },
    /// Remove everything `install` set up
    Uninstall {
        /// Only show what would change
        #[arg(long)]
        dry_run: bool,
        /// Do not ask before changing
        #[arg(long, short)]
        yes: bool,
        /// Keep the config and the learned numbers
        #[arg(long)]
        keep_data: bool,
    },
    /// Check cgroups, GPU counters, hooks and versions
    Doctor,
    /// Take over the learned numbers of the `hw` script from its history.json
    Import { file: PathBuf },
    /// Show what the hook makes of a command
    Classify {
        command: String,
        /// The directory the command would run in
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
    },
    /// Print the completion script of a shell
    Completions { shell: clap_complete::Shell },
    /// Stays with one job until it is over (started by the hook)
    #[command(hide = true)]
    Follow { id: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Status) {
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "cc-hw", &mut std::io::stdout());
            ExitCode::SUCCESS
        }
        Command::Doctor => doctor(),
        // The hook never stands in the way of a session, whatever happens.
        Command::Hook { .. } => ExitCode::SUCCESS,
        _ => {
            eprintln!("cc-hw: this command is not built yet");
            ExitCode::from(2)
        }
    }
}

fn doctor() -> ExitCode {
    use cc_hw_core::doctor::Level;
    println!("cc-hw {}", env!("CARGO_PKG_VERSION"));
    let mut failed = false;
    for check in cc_hw_core::doctor::run(&cc_hw_core::paths::Paths::new()) {
        let mark = match check.level {
            Level::Ok => "ok  ",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
            Level::Info => "    ",
        };
        failed |= check.level == Level::Fail;
        println!("{mark}  {}", check.text);
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
