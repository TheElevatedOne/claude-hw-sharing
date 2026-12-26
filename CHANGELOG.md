# Changelog

## 0.1.0

The first version.

- Added: the hook that books RAM, CPU threads, GPU and VRAM for builds, tests, games, emulators and GPU jobs of
  all Claude Code sessions, lets them run side by side while they fit and refuses with `HW BUSY` when they do
  not. It waits up to a minute when room is expected by then.
- Added: every job runs in a systemd scope of its own, in a slice that caps the RAM of all jobs together. What
  a job takes is measured and booked next time.
- Added: CPU shares by affinity that follow the number of building sessions; `nproc` shows the share.
- Added: `cc-hw status`, `wait`, `quiet`, `claim`, `more`, `done`, `classify`, `doctor`.
- Added: the questions and answers between sessions (`HW? ...`, `HW: yes`, `HW: wait <minutes>`, `HW: free`)
  and the user's answer to a request for more RAM are read by a hook and take effect at once.
- Added: a Claude Code plugin with the hooks and the `hw-sharing` skill, and `cc-hw install` and
  `cc-hw uninstall`, which set up and remove the slice, an example config and the plugin.
- Added: detection of CPU threads and core pairs, RAM, cgroups and AMD, Intel and NVIDIA GPUs; limits derived
  from the computer, or set in `config.toml`.
- Added: without cgroup v2 or a systemd user session jobs are only booked, without a RAM cap.
- Added: `cc-hw import` takes over learned numbers from another `history.json`.
- Added: completions for bash, zsh and fish.
