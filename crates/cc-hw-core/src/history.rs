//! What earlier runs of a command took: the learned numbers.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{PARTS, Part, Take};

/// The runs of one command in one project.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
    /// How long the last 9 runs took.
    pub seconds: Vec<f64>,
    /// What the last 5 runs took: GB RAM, CPU threads, GPU percent, GB VRAM.
    pub ram: Vec<f64>,
    pub cpu: Vec<f64>,
    pub gpu: Vec<f64>,
    pub vram: Vec<f64>,
    /// GB RAM of runs that were measured with the file cache in it: too high, so only an upper limit.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub peak: Vec<f64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Entry {
    pub fn part(&self, part: Part) -> &[f64] {
        match part {
            Part::Ram => &self.ram,
            Part::Cpu => &self.cpu,
            Part::Gpu => &self.gpu,
            Part::Vram => &self.vram,
        }
    }

    fn part_mut(&mut self, part: Part) -> &mut Vec<f64> {
        match part {
            Part::Ram => &mut self.ram,
            Part::Cpu => &mut self.cpu,
            Part::Gpu => &mut self.gpu,
            Part::Vram => &mut self.vram,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    pub entries: BTreeMap<String, Entry>,
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

impl History {
    /// The learned numbers; none when the file is missing or broken.
    pub fn load(path: &Path) -> History {
        let entries = std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        History { entries }
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.get(key)
    }

    /// Adds a run. Without `seen` only its duration is known.
    pub fn add(&mut self, key: &str, seconds: f64, seen: Option<&Take>) {
        let entry = self.entries.entry(key.to_string()).or_default();
        entry.seconds.push(seconds.round());
        keep_last(&mut entry.seconds, 9);
        if let Some(seen) = seen {
            entry.peak.clear();
            for part in PARTS {
                let list = entry.part_mut(part);
                list.push(round2(seen.get(part)));
                keep_last(list, 5);
            }
        }
    }

    /// Writes the file in one step, so that no reader ever sees half of it.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(&self.entries)?)?;
        std::fs::rename(&tmp, path)
    }

    /// Adds a run to the file. Only to be called while holding the lock of the state.
    pub fn record(path: &Path, key: &str, seconds: f64, seen: Option<&Take>) -> std::io::Result<()> {
        let mut history = History::load(path);
        history.add(key, seconds, seen);
        history.save(path)
    }
}

fn keep_last(list: &mut Vec<f64>, most: usize) {
    if list.len() > most {
        list.drain(..list.len() - most);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_runs_are_kept() {
        let mut history = History::default();
        for n in 0..12 {
            history.add("p|make", n as f64 + 0.4, Some(&Take::new(n as f64, 2.0, 0.0, 0.0)));
        }
        let entry = history.get("p|make").unwrap();
        assert_eq!(entry.seconds, (3..12).map(|n| n as f64).collect::<Vec<_>>());
        assert_eq!(entry.ram, vec![7.0, 8.0, 9.0, 10.0, 11.0]);
        assert_eq!(entry.cpu.len(), 5);
    }

    #[test]
    fn a_measured_run_replaces_the_old_upper_limit() {
        let mut history = History::default();
        history.entries.insert("p|make".into(), Entry { peak: vec![9.0], seconds: vec![5.0], ..Default::default() });
        history.add("p|make", 6.0, None);
        assert_eq!(history.get("p|make").unwrap().peak, vec![9.0], "a run that was not measured keeps it");
        history.add("p|make", 6.0, Some(&Take::new(1.234, 1.0, 0.0, 0.0)));
        let entry = history.get("p|make").unwrap();
        assert!(entry.peak.is_empty());
        assert_eq!(entry.ram, vec![1.23]);
    }

    #[test]
    fn the_file_round_trips_and_a_broken_one_is_empty() {
        let dir = std::env::temp_dir().join(format!("cc-hw-test-history-{}", std::process::id()));
        let path = dir.join("deep/history.json");
        History::record(&path, "p|cargo build", 61.7, Some(&Take::new(2.0, 8.0, 0.0, 0.0))).unwrap();
        History::record(&path, "p|cargo build", 59.0, None).unwrap();
        let history = History::load(&path);
        assert_eq!(history.get("p|cargo build").unwrap().seconds, vec![62.0, 59.0]);
        std::fs::write(&path, "{ not json").unwrap();
        assert!(History::load(&path).entries.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
