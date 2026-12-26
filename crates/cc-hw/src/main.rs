//! cc-hw: the command line and the hook.

use std::path::PathBuf;
use std::process::ExitCode;

use cc_hw_core::{Kind, commands};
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
    Follow { id: String, want: String },
}

fn main() -> ExitCode {
    // The hook runs before every shell command of every session: it starts without the
    // command line parser, and it always succeeds.
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("hook") {
        cc_hw_core::hook::run(args.next().and_then(|s| s.parse().ok()).unwrap_or(0));
        return ExitCode::SUCCESS;
    }
    let cli = Cli::parse();
    match cli.command.unwrap_or(Command::Status) {
        Command::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "cc-hw", &mut std::io::stdout());
            ExitCode::SUCCESS
        }
        Command::Doctor => doctor(),
        Command::Status => report(cc_hw_core::commands::status(&rt())),
        Command::Wait => outcome(commands::wait(&rt())),
        Command::Quiet { minutes, what } => outcome(commands::claim(&rt(), Kind::Quiet, minutes, &what.join(" "), None)),
        Command::Claim { kind, minutes, mut what } => {
            let Some(kind) = Kind::parse(&kind).filter(|k| *k != Kind::Quiet) else {
                eprintln!("cc-hw: `{kind}` is no kind of job; use build, test, game, gpu or emulator");
                return ExitCode::from(2);
            };
            // A last word such as `8G` is the RAM it takes.
            let ram = if what.len() > 1 { what.last().and_then(|w| gigabytes(w, true)) } else { None };
            if ram.is_some() {
                what.pop();
            }
            outcome(commands::claim(&rt(), kind, minutes, &what.join(" "), ram))
        }
        Command::More { gb, minutes, why } => match gigabytes(&gb, false) {
            Some(gb) => outcome(commands::more(&rt(), gb, minutes, &why.join(" "))),
            None => {
                eprintln!("cc-hw: `{gb}` is no amount of RAM; write it like 20 or 20G");
                ExitCode::from(2)
            }
        },
        Command::Done { what } => outcome(commands::done(&rt(), what.is_some())),
        Command::Follow { id, want } => {
            let rt = rt();
            if let Err(err) = cc_hw_core::follow::run(&rt, &id, &want) {
                cc_hw_core::hook::log(&rt.paths, &format!("follower of {id}: {err:#}"));
            }
            ExitCode::SUCCESS
        }
        Command::Classify { command, cwd } => classify(&command, cwd),
        // The hook never stands in the way of a session, whatever happens.
        Command::Hook { .. } => ExitCode::SUCCESS,
        Command::Install { dry_run, yes, from } => {
            let paths = cc_hw_core::paths::Paths::new();
            carry_out("install", cc_hw_core::install::install(&paths, from.as_deref()), dry_run, yes)
        }
        Command::Uninstall { dry_run, yes, keep_data } => {
            let paths = cc_hw_core::paths::Paths::new();
            carry_out("uninstall", cc_hw_core::install::uninstall(&paths, keep_data), dry_run, yes)
        }
        Command::Import { file } => match cc_hw_core::install::import(&cc_hw_core::paths::Paths::new(), &file) {
            Ok((taken, known, broken)) => {
                println!("{taken} jobs taken over, {known} that cc-hw already knew left as they are, {broken} not readable. {} was not changed.", file.display());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("cc-hw: {}: {err:#}", file.display());
                ExitCode::FAILURE
            }
        },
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

/// What the hook makes of a command: one line for every heavy program it starts, the one it
/// is booked as first.
fn classify(command: &str, cwd: Option<PathBuf>) -> ExitCode {
    use cc_hw_core::classify;
    let paths = cc_hw_core::paths::Paths::new();
    let cwd = cwd.or_else(|| std::env::current_dir().ok()).unwrap_or_default();
    let (file, problems) = cc_hw_core::config::File::load(&paths.config);
    for problem in problems {
        eprintln!("cc-hw: config: {problem}");
    }
    if classify::forced(command) {
        println!("not checked: HW_FORCE=1");
        return ExitCode::SUCCESS;
    }
    let found = classify::classify(command, &cwd.to_string_lossy(), &file.rules());
    let Some(booked) = classify::pick(found.clone()) else {
        println!("no job");
        return ExitCode::SUCCESS;
    };
    let mut shown: Vec<&classify::Found> = vec![&booked];
    for job in &found {
        if !shown.contains(&job) {
            shown.push(job);
        }
    }
    for job in shown {
        println!("{}\t{}\t{}\t{}", job.kind.name(), job.key, job.label, job.outside.as_deref().unwrap_or("-"));
    }
    ExitCode::SUCCESS
}

fn rt() -> cc_hw_core::runtime::Rt {
    cc_hw_core::runtime::Rt::new(cc_hw_core::paths::Paths::new())
}

/// Prints what a command has to say; an error goes to stderr and fails the command.
fn report(result: anyhow::Result<String>) -> ExitCode {
    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("cc-hw: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// `8G`, `8GB`, `7.5G` as GB; with `unit_needed` a plain number is no amount.
fn gigabytes(text: &str, unit_needed: bool) -> Option<f64> {
    let number = text.trim_end_matches(['B', 'b']).trim_end_matches(['G', 'g']);
    if unit_needed && number.len() == text.len() {
        return None;
    }
    number.parse::<f64>().ok().filter(|gb| gb.is_finite() && *gb > 0.0)
}

/// Prints what a command has to say; it fails when it could not do what was asked.
fn outcome(result: anyhow::Result<commands::Outcome>) -> ExitCode {
    match result {
        Ok(outcome) => {
            println!("{}", outcome.text);
            if outcome.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Err(err) => {
            eprintln!("cc-hw: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// Shows what `install` or `uninstall` would change, asks, and changes it.
fn carry_out(name: &str, plan: cc_hw_core::install::Plan, dry_run: bool, yes: bool) -> ExitCode {
    use std::io::{BufRead, IsTerminal, Write};
    if let Some(why) = &plan.refused {
        eprintln!("cc-hw: {why}");
        return ExitCode::FAILURE;
    }
    if plan.steps.is_empty() {
        println!("Nothing to change.");
    } else {
        println!("cc-hw {name} {}:", if dry_run { "would do this" } else { "does this" });
        for step in &plan.steps {
            println!("  {}", step.what);
        }
    }
    for note in &plan.notes {
        println!("Note: {note}");
    }
    if dry_run || plan.steps.is_empty() {
        return ExitCode::SUCCESS;
    }
    if !yes {
        if !std::io::stdin().is_terminal() {
            eprintln!("cc-hw: nothing was changed. Run it again with --yes to do the above.");
            return ExitCode::from(2);
        }
        print!("Go on? [y/N] ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        if !matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
            println!("Nothing was changed.");
            return ExitCode::from(2);
        }
    }
    let (lines, ok) = plan.run();
    for line in lines {
        println!("{line}");
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
