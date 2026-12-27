# cc-hw

![Static Badge](https://img.shields.io/badge/CLAUDE-VIBECODED?style=for-the-badge&logo=claude&label=VIBECODED&labelColor=%23333333&color=%23de7356) [![AUR Version](https://img.shields.io/aur/version/cc-hw-bin?style=for-the-badge&logo=archlinux)](https://aur.archlinux.org/packages/cc-hw-bin) [![AUR Version](https://img.shields.io/aur/version/cc-hw-git?style=for-the-badge&logo=archlinux)](https://aur.archlinux.org/packages/cc-hw-git)

Several [Claude Code][claude-code] sessions on one Linux computer share its RAM, CPU threads and GPU. `cc-hw` books
every build, test, game, emulator and GPU job a session starts. Jobs of different sessions run side by side while
they fit, and a job that does not fit waits for its turn instead of freezing the desktop.

Three sessions that build at the same time each get a third of the CPU threads, and `nproc` tells each build so:

```console
$ cc-hw status
RAM 21.4 of 31 GB free, jobs 5.1 of 14 GB, load 11.80 of 16, GPU 12%, VRAM 1.0 of 12 GB
Booked: 9.0 GB RAM, 16 of 16 CPU threads, GPU 0%, 0.0 GB VRAM
api                         4.9 cores  2.1 GB  GPU   0%  cargo build --release, for 41 s (usually 3 min) on 5 threads
shop                        5.2 cores  1.8 GB  GPU   0%  make -j5, for 18 s (usually 55 s) on 5 threads
firmware                    5.6 cores  1.2 GB  GPU   0%  ninja -C build, for 6 s on 6 threads
docs                       nothing
```

## Contents

- **[Features](#features)**
- **[Requirements](#requirements)**
- **[Installation](#installation)**
  - [The program](#the-program)
  - [The Claude Code side](#the-claude-code-side)
  - [Removing it](#removing-it)
- **[Usage](#usage)**
  - [What a session sees](#what-a-session-sees)
  - [Commands](#commands)
  - [What counts as a job](#what-counts-as-a-job)
- **[Configuration](#configuration)**
- **[How it works](#how-it-works)**
- **[Without systemd or cgroups](#without-systemd-or-cgroups)**
- **[Limitations](#limitations)**
- **[Development](#development)**
- **[License](#license)**

## Features

- **Nothing to remember**: a Claude Code plugin gives every session the hooks and a skill. Sessions book, wait and
  answer each other by themselves.
- **Out of the way**: a command that starts no job passes the hook in about 2 ms and never touches the bookings.
- **CPU shares that follow the load**: two building sessions get half of the threads each, three a third. A build
  that is already running is narrowed when another starts and widened when it ends.
- **A RAM cap for all jobs together**: by default 45% of the RAM, held by a systemd slice. A job that takes more
  than it booked is the one the kernel stops, not its neighbour, and its session is told why.
- **Learns**: how long a job takes and how much RAM, CPU, GPU and VRAM it uses is measured in its own cgroup and
  booked next time. File cache is not counted as RAM.
- **GPU and VRAM**: games, emulators and GPU jobs are booked on one card. AMD and Intel are read from the kernel,
  NVIDIA through NVML. A computer without a GPU works too.
- **A fair queue**: who was refused first starts first. A short job may overtake when it is over before the one
  ahead could start.
- **Sessions talk**: a session that is blocked by a game or a measurement asks the other one (`HW? ...`), and a
  `HW: yes` takes effect at once.
- **Never in the way**: an error, a held lock or a broken state file lets the command run and is written to a log.
  The program never sends a signal to a process.

## Requirements

- Linux and [Claude Code][claude-code].
- Rust 1.85 or newer to build.
- For the RAM cap and measured RAM: cgroup v2 and a systemd user session with the `memory` controller delegated.
  This is the default on current desktop distributions. Without it `cc-hw` [still books](#without-systemd-or-cgroups).
- Optional: an AMD, Intel or NVIDIA GPU. For NVIDIA the driver's `libnvidia-ml.so.1`.

`cc-hw doctor` shows what was found:

```console
$ cc-hw doctor
cc-hw 0.1.0
ok    CPU: 16 threads in 8 pairs (0,8 1,9 2,10 3,11 4,12 5,13 6,14 7,15)
ok    RAM: 31 GB
ok    GPU: card1, AMD (amdgpu), 12 GB VRAM; its load and the use of single programs can be read
ok    cgroup v2 and a systemd user session with the memory controller: every job gets a cgroup, all jobs together a RAM cap
      limits: jobs get 14 GB RAM together, 3 GB stay free, builds get at least 4 threads, 2 threads may be booked beyond the real ones
      config: ~/.config/cc-hw/config.toml (not there, defaults)
ok    Claude Code 2.1.358 (Claude Code)
ok    sessions: 4 live
ok    plugin cc-hw@claude-hw-sharing 0.1.0 is installed and enabled
```

## Installation

There are two parts: the program `cc-hw`, and the plugin that makes Claude Code call it.

### The program

On Arch Linux, from the AUR:

| Package | Installs |
| --- | --- |
| [cc-hw-bin](https://aur.archlinux.org/packages/cc-hw-bin) | The binary of the latest release |
| [cc-hw-git](https://aur.archlinux.org/packages/cc-hw-git) | A build of the current `main` branch |

```sh
yay -S cc-hw-bin
```

The [releases](https://github.com/TheElevatedOne/claude-hw-sharing/releases) have an x86_64 Linux tarball laid out
like `/usr`. The one of 0.1.0 needs glibc 2.39 (Arch Linux, Fedora 40, Ubuntu 24.04); for older systems take the file
with `glibc2.28` in its name. Later releases run with glibc 2.28 and newer:

```sh
tar xf cc-hw-0.1.0-linux-x86_64.tar.gz
sudo cp -a cc-hw-0.1.0-linux-x86_64/bin cc-hw-0.1.0-linux-x86_64/share /usr/local/
```

With cargo:

```sh
cargo install --locked --git https://github.com/TheElevatedOne/claude-hw-sharing cc-hw
```

Or from a checkout, which also installs the completions for bash, zsh and fish:

```sh
git clone https://github.com/TheElevatedOne/claude-hw-sharing
cd claude-hw-sharing
make
sudo make install
```

`make install` installs to `/usr/local`; set `PREFIX` and `DESTDIR` for another place. `cc-hw` has to be on the
`PATH` of the shells Claude Code starts.

### The Claude Code side

```sh
cc-hw install --dry-run   # only shows what it would change
cc-hw install
```

`install` shows its changes and asks before it makes them (`--yes` skips the question):

| Change | What for |
|---|---|
| `~/.config/systemd/user/cchw.slice` | The RAM cap for all jobs together. |
| `~/.config/cc-hw/config.toml` | An example config with every line commented out. Only when there is none. |
| `claude plugin marketplace add TheElevatedOne/claude-hw-sharing` | Makes the plugin known to Claude Code. |
| `claude plugin install cc-hw@claude-hw-sharing` | The hooks and the `hw-sharing` skill for every session. |

It never edits `settings.json`. Running sessions get the hooks with `/reload-plugins` or a restart. With
`--from DIR` the plugin comes from a checkout instead of GitHub.

You can also register the plugin by hand with the two `claude plugin` commands of the table. The hooks do nothing
while `cc-hw` is not installed.

### Removing it

```sh
cc-hw uninstall              # everything install set up, the state, the config and the learned numbers
cc-hw uninstall --keep-data  # keeps the config and the learned numbers
```

`uninstall` refuses while jobs run. To switch the booking off for a while, `claude plugin disable cc-hw@claude-hw-sharing`
is enough.

## Usage

### What a session sees

Nothing, as long as there is room. A build simply starts, in a cgroup of its own, on its share of the threads. The
first job of a session comes with a short text of the rules, and a job that shares the CPU with this line:

```text
HW: others run jobs too, so this got 8 of 16 CPU threads (nproc shows it); it gets more as soon as they are done.
```

So builds must use `-j$(nproc)` and never a fixed number.

When there is no room, the hook waits up to 60 seconds if room is expected by then. Otherwise the command is
refused and the refusal says what to do:

```text
HW BUSY, not started. api holds 13.8 GB RAM (0.2 GB are free for jobs, this needs 3.5): make -s, for 4 min (usually 5 min).
Run `cc-hw wait` with run_in_background; it ends when it is your turn.
```

`cc-hw wait` ends when the job fits and keeps its place free for 3 minutes. A job that blocks others for long (a
game, an emulator, a quiet machine for a measurement) cannot be waited out, so the refusal tells the session to ask:

```text
HW BUSY, not started. bench needs a quiet machine: frame times, for 12 s, until 18:01.
1. SendMessage to "bench" with this text:
HW? shop wants to run make -s (3.0 GB RAM, 4 CPU threads). You run frame times, for 12 s, until 18:01. Answer me with SendMessage, first line `HW: yes` (run it beside yours), `HW: wait <minutes>` or `HW: free` (you stopped yours).
2. Run `cc-hw wait` with run_in_background; it ends when it is your turn.
```

The hook reads the answer when it is sent. After `HW: yes` the same command starts.

### Commands

| Command | What it does |
|---|---|
| `cc-hw` or `cc-hw status` | Free RAM, load, GPU, what is booked, which session runs what, who waits. |
| `cc-hw wait` | Blocks until the refused job of this session can start. |
| `cc-hw quiet MINUTES WHAT` | Nobody else starts jobs meanwhile, to measure performance. At most 20 minutes. |
| `cc-hw claim KIND MINUTES WHAT [8G]` | Books a job the hook cannot see. `KIND` is `build`, `test`, `game`, `gpu` or `emulator`. |
| `cc-hw more GB MINUTES WHY` | More RAM than the cap for a session that runs alone. The session asks the user; a yes raises the cap. |
| `cc-hw done` | Gives back quiet, claims and the place in the queue. `cc-hw done ram` gives back the extra RAM. |
| `cc-hw classify 'COMMAND'` | Shows what the hook makes of a command line. |
| `cc-hw doctor` | Checks CPU, RAM, GPU, cgroups, Claude Code, the plugin and other booking hooks. |
| `cc-hw install`, `cc-hw uninstall` | See [Installation](#installation). |
| `cc-hw import FILE` | Takes over learned numbers from another `history.json`. What is already known is kept. |
| `cc-hw completions SHELL` | Prints the completion script for `bash`, `zsh`, `fish`, `elvish` or `powershell`. |

`wait`, `quiet`, `claim`, `more` and `done` are for sessions and only work inside one. `status`, `classify` and
`doctor` work in any terminal.

```console
$ cc-hw classify 'cd app && ./gradlew assembleDebug && adb install app.apk'
build	gradlew assembleDebug	gradlew assembleDebug	-
$ cc-hw classify 'git status'
no job
```

The columns are the kind of job, the name its numbers are remembered under, what `status` shows, and for a program
that runs outside of the command (a Steam game, a virtual machine) how it is found.

### What counts as a job

The hook splits the command line as a shell does (`&&`, `;`, pipes, subshells, `bash -c`, `env`, `sudo`, `timeout`
and other wrappers) and looks at every program it starts:

- **Builds**: `make`, `ninja`, `cargo build`, `gradle`, `mvn`, `go build`, `dotnet build`, `meson compile`, `makepkg`,
  `npm run build` and the like.
- **Tests**: `cargo test`, `pytest`, `ctest`, `go test`, `jest`, `vitest` and the like.
- **Games**: Steam, Proton and Wine programs, `gamescope`, also when started through the compositor.
- **Emulators**: QEMU, Android emulators, virtual machines started with `virsh`.
- **GPU jobs**: training and rendering programs.
- **Scripts**: a script is read, up to three levels deep, and counts as what it starts. `./build.sh` that calls
  `make` is a build; `./run.sh status` is not a job.

`make clean`, `cargo --version`, `gradle --stop` and other commands that only tell or tidy are not jobs. Programs
of your own go into the config (`[[commands]]`). `HW_FORCE=1` in front of a command skips the check.

## Configuration

`~/.config/cc-hw/config.toml` (or `$XDG_CONFIG_HOME/cc-hw/config.toml`). Every line is optional: without the file
the values come from the computer. `cc-hw doctor` shows the values in use.
[`data/config.example.toml`](data/config.example.toml) explains every key.

| Key | Default | Meaning |
|---|---|---|
| `jobs_gb` | 45% of the RAM | GB of RAM all jobs together may take. Run `cc-hw install` again after changing it. |
| `reserve_gb` | 10% of the RAM, at least 2 | GB that stay free for the desktop. |
| `more_keeps_gb` | `reserve_gb` + 1 | GB that stay free when the user allowed more than `jobs_gb`. |
| `build_threads` | a quarter of the threads, 2 to 4 | Threads the builds of one session get at least; with less they wait. |
| `spare_threads` | an eighth of the threads | Threads that may be booked beyond the real ones. |
| `gpu_load` | `130` | Percent of the GPU that may be booked. Two heavy games do not fit, a light program beside one does. |
| `light_seconds` | `15` | Jobs that usually take less never wait for CPU threads. |
| `gpu` | the card with the most VRAM | The card that is booked, by its name in `/sys/class/drm`. |
| `[guess]` | see the example | What a job books that was never measured. |
| `[[commands]]` | none | `pattern` and `kind` for programs the hook does not know. |

Other files:

| File | Content |
|---|---|
| `$XDG_RUNTIME_DIR/cc-hw/` | Bookings, queue, notes for sessions and `errors.log`. Gone after a restart of the computer. |
| `~/.local/state/cc-hw/history.json` | What jobs took in earlier runs, per project and command. |

## How it works

There is no daemon. The plugin registers two hooks:

- Before every `Bash` and `Monitor` command, `cc-hw hook 60` reads the command. Most commands start no job and are
  let through at once. For a job it measures the computer for 0.2 s, takes a lock on the state file, and either
  books the job or refuses it.
- After `SendMessage` and `AskUserQuestion`, `cc-hw hook` reads the questions and answers between sessions and the
  user's answer to a request for more RAM.

For a booked job the hook starts a follower, which is `cc-hw` again, detached. The follower finds the shell of the
command, moves it into a scope of its own in `cchw.slice`, and stays until the job is over. It measures RAM, CPU,
GPU and VRAM, moves the job to other CPU threads when the shares change, watches for a kill by the kernel, and
writes what the job took to the history. Programs that detach from their shell at once, as games do, are found
and followed to their end.

Everybody who waits (a hook, `cc-hw wait`, the followers) is woken by a change of the state file instead of
polling it. The decisions are a pure function of the state, the measurements and the clock, and are tested as
such.

## Without systemd or cgroups

On a computer without cgroup v2, without a systemd user session or without the `memory` controller, `cc-hw` books
only. Jobs are still booked with their guess and their learned duration, the queue, the CPU shares and the
questions between sessions work. There is no RAM cap, RAM is not measured, and nobody is told about a kill.
`cc-hw doctor` and `cc-hw install` name what is missing, and the first line of `cc-hw status` says `no RAM cap`.

## Limitations

- Linux only.
- Developed and tested on one computer: Arch Linux, an AMD CPU with 16 threads, an AMD GPU. NVIDIA and Intel GPUs
  and CPUs with fast and slow cores were only tested with made-up `/sys` files and a stand-in NVML library.
- One GPU is booked. A second card is not used for sharing.
- `cc-hw` relies on two things Claude Code does not document: the list of live sessions in its config directory,
  and the way it starts the shell of a command. `cc-hw doctor` warns when the list looks different.
- Sessions can only ask each other when Claude Code lets them send messages. A session that bypasses permission
  prompts and one that does not are not told to ask each other; they wait.
- A session can skip the check with `HW_FORCE=1`. `cc-hw` is for sessions that cooperate, not a sandbox.
- A program that neither looks like a job nor is claimed is not booked. Its RAM still counts as taken.

## Development

```sh
make          # release build
make test     # unit tests and the decision tests
make e2e      # real processes and cgroups; needs a systemd user session, make and bash
```

`make e2e` takes about 4 minutes. Every test has its own state directory, list of sessions and systemd slice, and
touches no process it did not start.

Bugs and questions: [GitHub issues][issues]. For a job that was booked wrongly, add the output of
`cc-hw classify '<command>'` and of `cc-hw doctor`; for anything else `$XDG_RUNTIME_DIR/cc-hw/errors.log`.

## License

[GPL-3.0-or-later](LICENSE).

[claude-code]: https://claude.com/claude-code
[issues]: https://github.com/TheElevatedOne/claude-hw-sharing/issues
