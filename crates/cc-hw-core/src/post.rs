//! The hook after SendMessage and AskUserQuestion: the questions and answers sessions send each
//! other about jobs, and the user's answer to a request for more RAM.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};

use crate::hook::say;
use crate::paths::Paths;
use crate::runtime::Rt;
use crate::sessions::{self, Session};
use crate::systemd;
use crate::text::ME;
use crate::util::{clock, is_word, now};

const LOCK: Duration = Duration::from_secs(3);

/// What one session tells another about jobs.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// `HW? ...`: may I run this beside what you run?
    Question,
    /// `HW: yes`, `HW: free`, `HW: wait 10`: the first word, and the minutes if there are any.
    Answer { word: String, minutes: Option<f64> },
}

/// The first line of a message between sessions, when it is about jobs.
pub fn parse(text: &str) -> Option<Message> {
    let text = text.trim_start();
    if !text.get(..2)?.eq_ignore_ascii_case("hw") {
        return None;
    }
    let rest = &text[2..];
    if rest.starts_with('?') {
        return Some(Message::Question);
    }
    let rest = rest.strip_prefix(':')?.trim_start();
    let word: String = rest.chars().take_while(|c| is_word(*c)).collect();
    if word.is_empty() {
        return None;
    }
    let after = rest[word.len()..].trim_start_matches(|c: char| !is_word(c));
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    Some(Message::Answer { word: word.to_lowercase(), minutes: digits.parse().ok() })
}

/// The session a message was sent to: by the number in the address of its socket, or by its
/// name, with or without the `[ref]` Claude Code adds when names are not unique.
pub fn receiver(to: &str, live: &BTreeMap<String, Session>) -> Option<String> {
    let socket = to.rsplit('/').next().and_then(|file| file.strip_suffix(".sock")).filter(|_| to.contains('/')).and_then(|n| n.parse::<i32>().ok());
    let name = match to.trim_end().strip_suffix(']').and_then(|rest| rest.rsplit_once('[')) {
        Some((before, reference)) if !reference.is_empty() && reference.chars().all(is_word) => before.trim_end(),
        _ => to,
    };
    live.iter().find(|(_, s)| socket == Some(s.pid) || s.name == name).map(|(sid, _)| sid.clone())
}

fn agrees(answer: &str) -> bool {
    let first: String = answer.trim().chars().take_while(|c| is_word(*c)).collect::<String>().to_lowercase();
    matches!(first.as_str(), "yes" | "yeah" | "yep" | "ok" | "okay" | "sure" | "ano" | "áno")
}

pub fn answer(paths: &Paths, sid: &str, data: &Value) -> anyhow::Result<()> {
    match data["tool_name"].as_str() {
        Some("SendMessage") => sent(paths, sid, &data["tool_input"]),
        Some("AskUserQuestion") => asked_user(paths, sid, data),
        _ => Ok(()),
    }
}

/// Reads the questions and answers sessions send each other, so that a yes works at once.
fn sent(paths: &Paths, sid: &str, tool: &Value) -> anyhow::Result<()> {
    let Some(message) = parse(tool["message"].as_str().unwrap_or("")) else { return Ok(()) };
    let live = sessions::live(&paths.claude);
    let Some(other) = receiver(tool["to"].as_str().unwrap_or(""), &live) else { return Ok(()) };
    let rt = Rt::new(paths.clone());
    let mut st = rt.open(LOCK)?;
    match message {
        Message::Question => {
            st.asked.insert(format!("{sid}>{other}"), now());
        }
        Message::Answer { word, minutes } => {
            let yes = matches!(word.as_str(), "yes" | "ok" | "free" | "sure");
            st.answer(sid, &other, yes, minutes, &rt.ctx());
        }
    }
    st.save(&rt)
}

/// The user's answer to the question `more` told the session to ask.
fn asked_user(paths: &Paths, sid: &str, data: &Value) -> anyhow::Result<()> {
    let mut given: Vec<(&String, &Value)> = Vec::new();
    for part in [&data["tool_input"], &data["tool_response"]] {
        if let Some(answers) = part["answers"].as_object() {
            given.extend(answers.iter());
        }
    }
    let Some(reply) = given.iter().find(|(question, _)| question.starts_with("HW:")).map(|(_, a)| a.as_str().map_or_else(|| a.to_string(), str::to_string)) else {
        return Ok(());
    };
    let rt = Rt::new(paths.clone());
    let mut st = rt.open(LOCK)?;
    let Some(asked) = st.more.clone().filter(|m| m.sid == sid && !m.granted) else { return Ok(()) };
    if !agrees(&reply) {
        st.more = None;
        st.save(&rt)?;
        say("PostToolUse", json!({ "additionalContext": format!("HW: the user did not allow more RAM; stay below {:.0} GB.", rt.limits.jobs_gb) }));
        return Ok(());
    }
    match systemd::set_cap(&rt.paths.slice, asked.gb) {
        Ok(()) => {
            let until = now() + 60.0 * asked.minutes;
            st.more = Some(crate::state::More { granted: true, until, ..asked.clone() });
            st.save(&rt)?;
            say(
                "PostToolUse",
                json!({ "additionalContext": format!("HW: jobs may take {:.0} GB until {}. Run `{ME} done ram` when you no longer need it.", asked.gb, clock(until)) }),
            );
        }
        Err(err) => crate::hook::log(paths, &format!("more RAM was allowed but not set: {err}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_about_jobs() {
        assert_eq!(parse("HW? B wants to run make (1.0 GB RAM)"), Some(Message::Question));
        assert_eq!(parse("  hw: Yes\nfine with me"), Some(Message::Answer { word: "yes".into(), minutes: None }));
        assert_eq!(parse("HW: wait 10"), Some(Message::Answer { word: "wait".into(), minutes: Some(10.0) }));
        assert_eq!(parse("HW: wait, about 25 minutes"), Some(Message::Answer { word: "wait".into(), minutes: None }));
        assert_eq!(parse("HW:free"), Some(Message::Answer { word: "free".into(), minutes: None }));
        assert_eq!(parse("HW: wait <5>"), Some(Message::Answer { word: "wait".into(), minutes: Some(5.0) }));
        assert_eq!(parse("The build is done."), None);
        assert_eq!(parse("HW"), None);
        assert_eq!(parse("HW: "), None);
    }

    #[test]
    fn who_a_message_went_to() {
        let live: BTreeMap<String, Session> = [("s1", 100, "api worker"), ("s2", 200, "docs")]
            .iter()
            .map(|(sid, pid, name)| (sid.to_string(), Session { pid: *pid, name: name.to_string(), ..Default::default() }))
            .collect();
        assert_eq!(receiver("docs", &live).as_deref(), Some("s2"));
        assert_eq!(receiver("api worker [a1b2]", &live).as_deref(), Some("s1"));
        assert_eq!(receiver("/run/user/1000/claude/inbox/200.sock", &live).as_deref(), Some("s2"));
        assert_eq!(receiver("nobody", &live), None);
        assert_eq!(receiver("200.sock", &live), None);
    }

    #[test]
    fn what_counts_as_a_yes_of_the_user() {
        for yes in ["Yes", "yes, go ahead", " OK", "sure", "áno"] {
            assert!(agrees(yes), "{yes}");
        }
        for no in ["No", "yesterday", "not now", ""] {
            assert!(!agrees(no), "{no}");
        }
    }
}
