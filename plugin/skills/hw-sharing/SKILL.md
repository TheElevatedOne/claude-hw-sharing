---
name: hw-sharing
description: How to share this computer's RAM, CPU threads and GPU with the other Claude Code sessions through cc-hw. Use when a command is refused with `HW BUSY`, when a message starting with `HW?` or `HW:` arrives from another session, before measuring performance, before starting a heavy program the hook cannot recognise (own scripts, GPU jobs), when a job needs more RAM than the cap, or when a note says Linux killed a process of a job.
---

# Sharing the computer with other sessions

Several Claude Code sessions run on this computer at once. A hook (`cc-hw hook`) sees every Bash and Monitor command
before it starts. Builds, tests, games, emulators and GPU jobs are booked: RAM, CPU threads, GPU and VRAM. Jobs of
several sessions run side by side while everything fits. Plain commands are never held up.

`cc-hw status` shows free RAM, what is booked, which session runs what and who waits.

## Builds

Build with `-j$(nproc)`, never with a fixed number. `nproc` shows your share of the CPU threads: with two sessions
building it is half of them, and the share grows by itself when the other build ends.

## When a command is refused: `HW BUSY`

The command did not start. The refusal says who holds what and what to do. Do exactly that:

1. If it tells you to ask a session, send that session the given text with SendMessage. Ask once.
2. Run `cc-hw wait` in the background (`run_in_background`). It ends when it is your turn; then start the same command
   again within 3 minutes.
3. Meanwhile do work that needs no job, or end the turn.

Never work around a refusal: no renamed command, no wrapper script, no other tool. `HW_FORCE=1` in front of a command
skips the check; use it only when the user tells you to.

A subagent asks nobody and runs `cc-hw wait` in the foreground with a long timeout.

## When another session asks: `HW? ...`

Answer at once with SendMessage. The first line is one of:

- `HW: yes` — it may run its job beside yours. Be fair: say yes when both fit.
- `HW: wait <minutes>` — you need the machine for about that long.
- `HW: free` — you have stopped your job.

An answer (`HW: ...`) that reaches you needs no reply. A yes works by itself: just start the command again.

## Measuring performance

Frame times, benchmarks and timings need a quiet machine:

1. `cc-hw quiet <minutes> "<what you measure>"` — at most 20 minutes. If it is refused, do what it says.
2. Measure.
3. `cc-hw done` right after.

## Programs the hook cannot know

Own Python or GPU scripts, a simulator, anything heavy that does not look like a build, test, game or emulator:

`cc-hw claim <build|test|game|gpu|emulator> <minutes> "<what>" [<GB>G]`, then start it, and `cc-hw done` when it is over.

`cc-hw classify '<command>'` shows what the hook makes of a command line. Programs that should always be booked can be
named in the config file (`[[commands]]`).

## More RAM than the cap

All jobs together get a fixed amount of RAM (`cc-hw status` shows it). When one job needs more and no other session
runs jobs:

1. `cc-hw more <GB> <minutes> "<why>"`.
2. Ask the user with AskUserQuestion, with exactly the text it prints. A yes raises the cap by itself.
3. `cc-hw done ram` as soon as the job is over.

If a note says Linux killed a process of your job, the job took more RAM than it booked while the cap was reached. It
is booked with the real amount from then on: start it again, with fewer parallel jobs if it still does not fit.

## Tidy up

Stop games, emulators, servers and idle daemons (for example `gradle --stop`) as soon as their test is over. They hold
RAM and their booking for as long as they run.
