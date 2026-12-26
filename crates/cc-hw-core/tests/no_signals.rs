//! cc-hw never sends a signal to a process: it books, measures and moves, and what has to end is
//! ended by its session or by the kernel. This fails when the source starts to say otherwise.

use std::path::Path;

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn the_source_sends_no_signals() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let mut files = Vec::new();
    for name in ["cc-hw-core/src", "cc-hw/src"] {
        sources(&crates.join(name), &mut files);
    }
    assert!(files.len() > 10, "the source was found");
    // Built from parts, so that this file could be among the checked ones.
    let words = [["ki", "ll("].concat(), ["SIG", "KILL"].concat(), ["SIG", "TERM"].concat(), ["SIG", "STOP"].concat(), ["send_", "signal"].concat(), ["new(\"ki", "ll\""].concat(), ["pki", "ll"].concat(), ["cgroup.ki", "ll"].concat()];
    let mut found = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (number, line) in text.lines().enumerate() {
            if words.iter().any(|word| line.contains(word.as_str())) {
                found.push(format!("{}:{}: {}", file.display(), number + 1, line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}
