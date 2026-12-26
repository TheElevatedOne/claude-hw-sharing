//! The graphics card jobs book: which one, how much VRAM it has, how busy it is, and what
//! single programs take of it. A computer without one is fine.

pub mod drm;
pub mod nvml;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::util::{GB, number, read};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    Amd,
    Intel,
    Nvidia,
    Other,
}

impl Vendor {
    pub fn name(self) -> &'static str {
        match self {
            Vendor::Amd => "AMD",
            Vendor::Intel => "Intel",
            Vendor::Nvidia => "NVIDIA",
            Vendor::Other => "other",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Card {
    /// `card1`, or `nvidia` for a card only the NVIDIA library knows.
    pub name: String,
    pub device: PathBuf,
    pub vendor: Vendor,
    pub driver: String,
    /// Its PCI address, as programs name it in fdinfo.
    pub pci: String,
    /// Bytes of VRAM, when the card has its own and says how much.
    pub vram_total: Option<u64>,
}

/// The cards the kernel shows, by name.
pub fn cards(sys: &Path) -> Vec<Card> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(sys.join("class/drm")) else { return out };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(index) = name.strip_prefix("card") else { continue };
        if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let device = entry.path().join("device");
        let vendor = match read(device.join("vendor")).trim() {
            "0x1002" => Vendor::Amd,
            "0x8086" => Vendor::Intel,
            "0x10de" => Vendor::Nvidia,
            _ => Vendor::Other,
        };
        let uevent = read(device.join("uevent"));
        let value = |key: &str| uevent.lines().find_map(|l| l.strip_prefix(key)).unwrap_or("").to_string();
        let vram = number(device.join("mem_info_vram_total"));
        out.push(Card {
            name,
            vendor,
            driver: value("DRIVER="),
            pci: value("PCI_SLOT_NAME="),
            vram_total: (vram > 0).then_some(vram),
            device,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// What programs have used of the card at one moment.
#[derive(Clone)]
pub struct Reading {
    pub at: Instant,
    clients: HashMap<u64, drm::Counter>,
    /// Microseconds since 1970, for the NVIDIA library.
    stamp: u64,
    nvidia_vram: u64,
}

impl Reading {
    /// GB of VRAM the programs held.
    pub fn vram(&self) -> f64 {
        (self.clients.values().map(|c| c.vram).sum::<u64>() + self.nvidia_vram) as f64 / GB
    }

    pub fn is_empty(&self) -> bool {
        self.clients.is_empty() && self.nvidia_vram == 0
    }
}

pub struct Gpu {
    pub card: Card,
    nvml: Option<nvml::Nvml>,
    proc: PathBuf,
}

impl Gpu {
    /// The card that is booked: the one named `wanted`, else the one with the most VRAM.
    pub fn detect(sys: &Path, proc: &Path, wanted: Option<&str>) -> Option<Gpu> {
        let mut cards = cards(sys);
        let nvidia = cards.iter().position(|c| c.vendor == Vendor::Nvidia);
        let try_nvml = nvidia.is_some() || proc.join("driver/nvidia").is_dir() || std::env::var_os("CC_HW_NVML").is_some();
        let mut nvml = if try_nvml { nvml::Nvml::open() } else { None };
        let mut nvml_card = None;
        if let Some(lib) = &nvml {
            let total = lib.memory().map(|(total, _)| total);
            let at = nvidia.unwrap_or_else(|| {
                cards.push(Card {
                    name: "nvidia".into(),
                    device: PathBuf::new(),
                    vendor: Vendor::Nvidia,
                    driver: "nvidia".into(),
                    pci: String::new(),
                    vram_total: None,
                });
                cards.len() - 1
            });
            cards[at].vram_total = total;
            nvml_card = Some(cards[at].name.clone());
        }
        let card = match wanted.and_then(|name| cards.iter().find(|c| c.name == name)) {
            Some(card) => card.clone(),
            // The first one of those with the most VRAM.
            None => cards.iter().rev().max_by_key(|c| c.vram_total.unwrap_or(0))?.clone(),
        };
        if nvml_card.as_deref() != Some(card.name.as_str()) {
            nvml = None;
        }
        Some(Gpu { card, nvml, proc: proc.to_path_buf() })
    }

    /// GB of VRAM the card has; None when it shares the RAM or does not say.
    pub fn vram_total(&self) -> Option<f64> {
        self.card.vram_total.map(|bytes| bytes as f64 / GB)
    }

    /// GB of VRAM in use by everything.
    pub fn vram_used(&self) -> Option<f64> {
        if let Some(lib) = &self.nvml {
            return lib.memory().map(|(_, used)| used as f64 / GB);
        }
        let file = self.card.device.join("mem_info_vram_used");
        file.is_file().then(|| number(file) as f64 / GB)
    }

    /// Percent of the time the card is busy right now, with everything that runs.
    pub fn busy(&self) -> Option<f64> {
        if let Some(lib) = &self.nvml {
            return lib.busy();
        }
        let file = self.card.device.join("gpu_busy_percent");
        file.is_file().then(|| number(file) as f64)
    }

    /// True when the use of single programs can be read.
    pub fn per_program(&self) -> bool {
        self.nvml.is_some() || matches!(self.card.driver.as_str(), "amdgpu" | "i915" | "xe")
    }

    pub fn read(&self, pids: &[i32]) -> Reading {
        let stamp = (crate::util::now() * 1e6) as u64;
        let (mut clients, mut nvidia_vram) = (HashMap::new(), 0);
        if let Some(lib) = &self.nvml {
            let held = lib.processes();
            nvidia_vram = pids.iter().filter_map(|pid| held.get(pid)).sum();
        } else {
            let pci = (!self.card.pci.is_empty()).then_some(self.card.pci.as_str());
            clients = drm::clients(&self.proc, pids, pci);
        }
        Reading { at: Instant::now(), clients, stamp, nvidia_vram }
    }

    /// Percent of the card the programs used between two readings. `pids` are those of the
    /// later one. For `count_new` see [`drm::percent`].
    pub fn percent(&self, before: &Reading, after: &Reading, pids: &[i32], count_new: bool) -> f64 {
        if let Some(lib) = &self.nvml {
            let used = lib.utilization(before.stamp);
            return pids.iter().filter_map(|pid| used.get(pid)).sum();
        }
        let seconds = after.at.duration_since(before.at).as_secs_f64();
        drm::percent(&before.clients, &after.clients, seconds, count_new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sys(cards: &[(&str, &str, &str, u64)]) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let sys = std::env::temp_dir().join(format!("cc-hw-test-gpu-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&sys);
        fs::create_dir_all(sys.join("class/drm")).unwrap();
        for (name, vendor, driver, vram) in cards {
            let device = sys.join("class/drm").join(name).join("device");
            fs::create_dir_all(&device).unwrap();
            fs::write(device.join("vendor"), format!("{vendor}\n")).unwrap();
            fs::write(device.join("uevent"), format!("DRIVER={driver}\nPCI_SLOT_NAME=0000:0{}:00.0\n", name.len())).unwrap();
            if *vram > 0 {
                fs::write(device.join("mem_info_vram_total"), vram.to_string()).unwrap();
                fs::write(device.join("mem_info_vram_used"), (vram / 4).to_string()).unwrap();
                fs::write(device.join("gpu_busy_percent"), "37\n").unwrap();
            }
            // Outputs of the card are no cards.
            fs::create_dir_all(sys.join("class/drm").join(format!("{name}-DP-1"))).unwrap();
        }
        sys
    }

    #[test]
    fn no_card_is_fine() {
        let sys = sys(&[]);
        assert!(Gpu::detect(&sys, Path::new("/nonexistent"), None).is_none());
        fs::remove_dir_all(sys).unwrap();
    }

    #[test]
    fn an_amd_card_says_what_it_has() {
        let sys = sys(&[("card1", "0x1002", "amdgpu", 12 << 30)]);
        let gpu = Gpu::detect(&sys, Path::new("/nonexistent"), None).unwrap();
        assert_eq!((gpu.card.name.as_str(), gpu.card.vendor, gpu.card.pci.as_str()), ("card1", Vendor::Amd, "0000:05:00.0"));
        assert_eq!(gpu.vram_total(), Some(12.0));
        assert_eq!(gpu.vram_used(), Some(3.0));
        assert_eq!(gpu.busy(), Some(37.0));
        assert!(gpu.per_program());
        fs::remove_dir_all(sys).unwrap();
    }

    #[test]
    fn an_intel_card_alone_has_no_vram_of_its_own() {
        let sys = sys(&[("card0", "0x8086", "i915", 0)]);
        let gpu = Gpu::detect(&sys, Path::new("/nonexistent"), None).unwrap();
        assert_eq!((gpu.card.vendor, gpu.vram_total(), gpu.vram_used(), gpu.busy()), (Vendor::Intel, None, None, None));
        fs::remove_dir_all(sys).unwrap();
    }

    #[test]
    fn the_card_with_the_most_vram_is_booked_unless_another_is_named() {
        let sys = sys(&[("card0", "0x8086", "i915", 0), ("card1", "0x1002", "amdgpu", 8 << 30), ("card2", "0x1002", "amdgpu", 8 << 30)]);
        assert_eq!(Gpu::detect(&sys, Path::new("/nonexistent"), None).unwrap().card.name, "card1");
        assert_eq!(Gpu::detect(&sys, Path::new("/nonexistent"), Some("card0")).unwrap().card.name, "card0");
        assert_eq!(Gpu::detect(&sys, Path::new("/nonexistent"), Some("card9")).unwrap().card.name, "card1");
        fs::remove_dir_all(sys).unwrap();
    }
}
