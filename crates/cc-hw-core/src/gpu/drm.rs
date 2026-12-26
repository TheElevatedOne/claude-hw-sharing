//! GPU time and VRAM of programs, from `/proc/PID/fdinfo` of their open DRM devices.
//! AMD and Intel drivers report there; the keys differ a little between drivers.

use std::collections::HashMap;
use std::path::Path;

use crate::util::read;

/// What one DRM client (one open device of one program) has used so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counter {
    /// Nanoseconds of GPU time for drawing and computing.
    pub ns: u64,
    /// The same as cycles, for drivers that count those (xe), with the cycles that passed.
    pub cycles: u64,
    pub total_cycles: u64,
    /// Bytes of VRAM it holds.
    pub vram: u64,
}

/// The engines that draw and compute. Video decoding and copying are left out.
const ENGINES: [&str; 3] = ["gfx", "compute", "render"];
const CYCLES: [&str; 2] = ["rcs", "ccs"];

fn amount(value: &str) -> u64 {
    let mut parts = value.split_whitespace();
    let number: u64 = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    match parts.next() {
        Some("KiB") => number << 10,
        Some("MiB") => number << 20,
        Some("GiB") => number << 30,
        _ => number,
    }
}

/// (client id, PCI address, counters) of one fdinfo file; None when it is no DRM client.
pub fn parse_fdinfo(text: &str) -> Option<(u64, String, Counter)> {
    if !text.contains("drm-client-id") {
        return None;
    }
    let (mut id, mut pci, mut counter) = (0u64, String::new(), Counter::default());
    let (mut resident, mut legacy) = (0u64, 0u64);
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        if key == "drm-client-id" {
            id = value.parse().unwrap_or(0);
        } else if key == "drm-pdev" {
            pci = value.to_string();
        } else if let Some(engine) = key.strip_prefix("drm-engine-") {
            if ENGINES.contains(&engine) {
                counter.ns += amount(value);
            }
        } else if let Some(engine) = key.strip_prefix("drm-total-cycles-") {
            if CYCLES.contains(&engine) {
                counter.total_cycles = counter.total_cycles.max(amount(value));
            }
        } else if let Some(engine) = key.strip_prefix("drm-cycles-") {
            if CYCLES.contains(&engine) {
                counter.cycles += amount(value);
            }
        } else if let Some(region) = key.strip_prefix("drm-resident-") {
            if region.starts_with("vram") || region.starts_with("local") {
                resident += amount(value);
            }
        } else if key == "drm-memory-vram" {
            legacy = amount(value);
        }
    }
    counter.vram = if resident > 0 { resident } else { legacy };
    (id != 0).then_some((id, pci, counter))
}

/// The DRM clients of these processes, by client id. With `pci` only those of that card.
pub fn clients(proc: &Path, pids: &[i32], pci: Option<&str>) -> HashMap<u64, Counter> {
    let mut out = HashMap::new();
    for pid in pids {
        let base = proc.join(pid.to_string());
        let Ok(fds) = std::fs::read_dir(base.join("fd")) else { continue };
        for fd in fds.flatten() {
            let Ok(target) = std::fs::read_link(fd.path()) else { continue };
            if !target.starts_with("/dev/dri/") {
                continue;
            }
            let info = read(base.join("fdinfo").join(fd.file_name()));
            if let Some((id, card, counter)) = parse_fdinfo(&info) {
                if pci.is_none_or(|want| card.is_empty() || card == want) {
                    out.insert(id, counter);
                }
            }
        }
    }
    out
}

/// Percent of the GPU these clients used between two readings that are `seconds` apart.
/// `count_new`: a client that was not there before has used all of its time in between
/// (true for a job that is followed all the time, false for a first look at a program).
pub fn percent(before: &HashMap<u64, Counter>, after: &HashMap<u64, Counter>, seconds: f64, count_new: bool) -> f64 {
    if seconds <= 0.0 {
        return 0.0;
    }
    let mut total = 0.0;
    for (id, now) in after {
        let old = match before.get(id) {
            Some(old) => *old,
            None if count_new => Counter::default(),
            None => continue,
        };
        total += now.ns.saturating_sub(old.ns) as f64 / 1e7 / seconds;
        let passed = now.total_cycles.saturating_sub(old.total_cycles);
        if passed > 0 && old.total_cycles > 0 {
            total += 100.0 * now.cycles.saturating_sub(old.cycles) as f64 / passed as f64;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    const AMD: &str = "pos:\t0\nflags:\t02100002\nmnt_id:\t26\nino:\t1100\ndrm-driver:\tamdgpu\ndrm-client-id:\t412\n\
        drm-pdev:\t0000:0b:00.0\npasid:\t32790\ndrm-total-cpu:\t0\ndrm-shared-cpu:\t0\ndrm-total-gtt:\t5120 KiB\n\
        drm-total-vram:\t812032 KiB\ndrm-shared-vram:\t20480 KiB\ndrm-memory-vram:\t812032 KiB\ndrm-memory-gtt: \t5120 KiB\n\
        drm-resident-vram:\t700000 KiB\ndrm-engine-gfx:\t5000000000 ns\ndrm-engine-compute:\t1000000000 ns\ndrm-engine-dec:\t999 ns\n";
    const OLD_AMD: &str = "drm-driver:\tamdgpu\ndrm-client-id:\t7\ndrm-pdev:\t0000:0b:00.0\ndrm-memory-vram:\t2048 KiB\ndrm-engine-gfx:\t10 ns\n";
    const I915: &str = "drm-driver:\ti915\ndrm-client-id:\t9\ndrm-pdev:\t0000:00:02.0\ndrm-engine-render:\t3000000000 ns\n\
        drm-engine-copy:\t5 ns\ndrm-engine-video:\t77 ns\ndrm-total-system0:\t4096 KiB\ndrm-resident-system0:\t4096 KiB\n";
    const XE: &str = "drm-driver:\txe\ndrm-client-id:\t3\ndrm-pdev:\t0000:03:00.0\ndrm-resident-vram0:\t3 MiB\n\
        drm-cycles-rcs:\t500\ndrm-total-cycles-rcs:\t1000\ndrm-cycles-vcs:\t9\ndrm-total-cycles-vcs:\t1000\n";

    #[test]
    fn amd_counts_drawing_and_computing_and_resident_vram() {
        let (id, pci, c) = parse_fdinfo(AMD).unwrap();
        assert_eq!((id, pci.as_str()), (412, "0000:0b:00.0"));
        assert_eq!(c.ns, 6_000_000_000);
        assert_eq!(c.vram, 700_000 << 10);
        assert_eq!(parse_fdinfo(OLD_AMD).unwrap().2.vram, 2048 << 10);
    }

    #[test]
    fn intel_render_engine_and_no_vram_on_shared_memory() {
        let (_, _, c) = parse_fdinfo(I915).unwrap();
        assert_eq!((c.ns, c.vram), (3_000_000_000, 0));
        let (_, _, c) = parse_fdinfo(XE).unwrap();
        assert_eq!((c.cycles, c.total_cycles, c.vram), (500, 1000, 3 << 20));
    }

    #[test]
    fn other_files_are_no_clients() {
        assert_eq!(parse_fdinfo("pos:\t0\nflags:\t02\n"), None);
        assert_eq!(parse_fdinfo("drm-client-id:\t0\n"), None);
    }

    #[test]
    fn percent_of_the_gpu() {
        let one = |ns| HashMap::from([(1u64, Counter { ns, ..Default::default() })]);
        // Half a second of GPU time within one second.
        assert_eq!(percent(&one(0), &one(500_000_000), 1.0, false), 50.0);
        // A client that appears: all of its time, or none.
        assert_eq!(percent(&HashMap::new(), &one(200_000_000), 1.0, true), 20.0);
        assert_eq!(percent(&HashMap::new(), &one(200_000_000), 1.0, false), 0.0);
        // A counter that went back (a new client with an old id) is no negative use.
        assert_eq!(percent(&one(9_000_000_000), &one(1), 1.0, false), 0.0);
        let cycles = |c, t| HashMap::from([(1u64, Counter { cycles: c, total_cycles: t, ..Default::default() })]);
        assert_eq!(percent(&cycles(100, 1000), &cycles(350, 2000), 1.0, false), 25.0);
    }
}
