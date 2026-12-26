//! The hook after SendMessage and AskUserQuestion: the questions and answers of sessions, and
//! the user's answer to a request for more RAM.

use crate::paths::Paths;

pub fn answer(_paths: &Paths, _sid: &str, _data: &serde_json::Value) -> anyhow::Result<()> {
    Ok(())
}
