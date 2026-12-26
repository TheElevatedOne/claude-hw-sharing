//! Small helpers for the files of /proc and /sys.

use std::path::Path;

pub const GB: f64 = (1u64 << 30) as f64;

/// The text of a file, empty when it cannot be read (the process is gone, the file never was).
pub fn read(path: impl AsRef<Path>) -> String {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => String::new(),
    }
}

/// The number a file holds, 0 when it holds none.
pub fn number(path: impl AsRef<Path>) -> u64 {
    read(path).trim().parse().unwrap_or(0)
}

/// The number after `name` at the start of a line, as in `MemTotal:  123 kB` or `oom_kill 2`.
pub fn field(text: &str, name: &str) -> u64 {
    field_text(text, name)
        .map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().unwrap_or(0)
        })
        .unwrap_or(0)
}

/// What follows `name` on its line, without the colon and the blanks.
pub fn field_text<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    for line in text.lines() {
        let Some(rest) = line.strip_prefix(name) else { continue };
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        let value = rest.trim_start();
        if value.len() < rest.len() {
            return Some(value.trim_end());
        }
    }
    None
}

/// `0-3,8,10-11` as numbers.
pub fn parse_list(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in text.trim().split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        if let (Ok(first), Ok(last)) = (first.trim().parse::<usize>(), last.trim().parse::<usize>()) {
            out.extend(first..=last);
        }
    }
    out
}

/// A letter, a digit or an underscore: what `\w` is.
pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The runs of word characters of a text.
pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c| !is_word(c)).filter(|w| !w.is_empty())
}

/// `90 s` or `4 min`.
pub fn ago(seconds: f64) -> String {
    if seconds >= 90.0 { format!("{:.0} min", seconds / 60.0) } else { format!("{seconds:.0} s") }
}

/// The time of day of a moment, as `14:05`, in the time zone of the computer.
pub fn clock(seconds: f64) -> String {
    let time = seconds as libc::time_t;
    // SAFETY: localtime_r writes into `parts` and reads nothing else of ours.
    let parts = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        libc::localtime_r(&time, &mut parts);
        parts
    };
    format!("{:02}:{:02}", parts.tm_hour, parts.tm_min)
}

/// Seconds since 1970.
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_read_with_and_without_colon() {
        let text = "MemTotal:       32775188 kB\nMemAvailable:   21337084 kB\noom_kill 3\ndrm-client-id:\t77\n";
        assert_eq!(field(text, "MemTotal"), 32775188);
        assert_eq!(field(text, "MemAvailable"), 21337084);
        assert_eq!(field(text, "oom_kill"), 3);
        assert_eq!(field(text, "drm-client-id"), 77);
        assert_eq!(field(text, "Mem"), 0);
        assert_eq!(field(text, "missing"), 0);
    }

    #[test]
    fn lists_of_cpus() {
        assert_eq!(parse_list("0-3,8,10-11\n"), vec![0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(parse_list("0,8"), vec![0, 8]);
        assert!(parse_list("").is_empty());
    }
}
