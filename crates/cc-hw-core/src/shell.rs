//! Splits a shell command line into its simple commands, as word lists.
//!
//! It is no shell: it only has to find the programs a command line starts. Quotes, escapes,
//! comments, `;`, `&&`, pipes, redirections and heredocs are understood; what is inside
//! `$(...)` in a quoted word is found later, by the classifier.

use crate::util::is_word;

const PUNCTUATION: &str = ";&|()<>`";
const WHITESPACE: &str = " \t\r\n";
const KEYWORDS: [&str; 13] = ["then", "do", "else", "elif", "if", "while", "until", "!", "{", "}", "fi", "done", "esac"];

/// The simple commands of a shell command line.
pub fn split(command: &str) -> Vec<Vec<String>> {
    let command = strip_heredocs(&command.replace("\\\n", " ")).replace('\n', "\n; ");
    let words = lex(&command).unwrap_or_else(|| rough(&command));
    let (mut out, mut now, mut skip) = (Vec::new(), Vec::<String>::new(), false);
    for word in words {
        if skip {
            skip = false;
        } else if is_redirection(&word) {
            // A redirection and its target are no arguments, and neither is the `2` of `2>`.
            if now.last().is_some_and(|last| last.len() == 1 && last.as_bytes()[0].is_ascii_digit()) {
                now.pop();
            }
            skip = true;
        } else if word.chars().all(|c| ";&|()`\n".contains(c)) || KEYWORDS.contains(&word.as_str()) {
            out.push(std::mem::take(&mut now));
        } else {
            now.push(word);
        }
    }
    out.push(now);
    out.retain(|segment| !segment.is_empty());
    out
}

/// `>`, `2>>`, `&>`, `<`, `>&`: digits or `&`, one `<` or `>`, then more of `<>&|`.
fn is_redirection(word: &str) -> bool {
    let rest = word.trim_start_matches(|c: char| c == '&' || c.is_ascii_digit());
    let mut chars = rest.chars();
    matches!(chars.next(), Some('<' | '>')) && chars.all(|c| "<>&|".contains(c))
}

/// Takes heredocs out: `cmd <<EOF > file`, the text and the closing `EOF` become `cmd  > file`.
fn strip_heredocs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("<<") {
        match heredoc(&rest[at..]) {
            Some((line, end)) => {
                out.push_str(&rest[..at]);
                out.push_str(line);
                out.push('\n');
                rest = &rest[at + end..];
            }
            None => {
                out.push_str(&rest[..at + 1]);
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// For a text that starts with `<<`: the rest of that line and where the heredoc ends.
fn heredoc(text: &str) -> Option<(&str, usize)> {
    let mut at = 2;
    if text[at..].starts_with('-') {
        at += 1;
    }
    at += text[at..].len() - text[at..].trim_start().len();
    let quote = text[at..].chars().next().filter(|c| *c == '\'' || *c == '"');
    if quote.is_some() {
        at += 1;
    }
    let tag_len: usize = text[at..].chars().take_while(|c| is_word(*c)).map(char::len_utf8).sum();
    if tag_len == 0 {
        return None;
    }
    let tag = &text[at..at + tag_len];
    at += tag_len;
    if let Some(quote) = quote {
        if !text[at..].starts_with(quote) {
            return None;
        }
        at += 1;
    }
    let line_end = at + text[at..].find('\n')?;
    let line = &text[at..line_end];
    let mut pos = line_end + 1;
    loop {
        let end = text[pos..].find('\n').map_or(text.len(), |n| pos + n);
        if text[pos..end].trim() == tag {
            return Some((line, end));
        }
        if end == text.len() {
            return None;
        }
        pos = end + 1;
    }
}

/// When the quotes of a command do not add up: split at the separators without minding quotes.
fn rough(command: &str) -> Vec<String> {
    let mut spaced = String::with_capacity(command.len() * 2);
    for c in command.chars() {
        if ";&|()\n`".contains(c) {
            spaced.push(' ');
            spaced.push(c);
            spaced.push(' ');
        } else {
            spaced.push(c);
        }
    }
    spaced.split_whitespace().map(str::to_string).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Space,
    Word,
    Punctuation,
    Quote(char),
    Escape,
    End,
}

/// The words of a command line: quotes are taken off, runs of `;&|()<>` and backticks are words
/// of their own, `#` starts a comment. None when a quote or an escape is left open.
fn lex(text: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = text.chars().collect();
    let mut pos = 0;
    let mut pushed: Option<char> = None;
    let mut state = State::Space;
    let mut out = Vec::new();
    loop {
        // One word.
        let (mut token, mut quoted) = (String::new(), false);
        // Where an escape returns to.
        let mut back = State::Word;
        loop {
            let next = pushed.take().or_else(|| {
                let c = chars.get(pos).copied();
                pos += c.is_some() as usize;
                c
            });
            let skip_line = |pos: &mut usize| {
                while *pos < chars.len() && chars[*pos] != '\n' {
                    *pos += 1;
                }
                *pos = (*pos + 1).min(chars.len());
            };
            match state {
                State::End => {
                    token.clear();
                    break;
                }
                State::Space => match next {
                    None => {
                        state = State::End;
                        break;
                    }
                    Some(c) if WHITESPACE.contains(c) => {
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                    Some('#') => skip_line(&mut pos),
                    Some('\\') => {
                        back = State::Word;
                        state = State::Escape;
                    }
                    Some(c) if PUNCTUATION.contains(c) => {
                        token = c.to_string();
                        state = State::Punctuation;
                    }
                    Some(c @ ('\'' | '"')) => state = State::Quote(c),
                    Some(c) => {
                        token = c.to_string();
                        state = State::Word;
                    }
                },
                State::Quote(quote) => {
                    quoted = true;
                    match next {
                        None => return None,
                        Some(c) if c == quote => state = State::Word,
                        Some('\\') if quote == '"' => {
                            back = State::Quote(quote);
                            state = State::Escape;
                        }
                        Some(c) => token.push(c),
                    }
                }
                State::Escape => match next {
                    None => return None,
                    Some(c) => {
                        // Within quotes only the quote and the backslash can be escaped.
                        if let State::Quote(quote) = back {
                            if c != '\\' && c != quote {
                                token.push('\\');
                            }
                        }
                        token.push(c);
                        state = back;
                    }
                },
                State::Word | State::Punctuation => match next {
                    None => {
                        state = State::End;
                        break;
                    }
                    Some(c) if WHITESPACE.contains(c) => {
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                    Some('#') => {
                        skip_line(&mut pos);
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                    Some(c) if state == State::Punctuation => {
                        if PUNCTUATION.contains(c) {
                            token.push(c);
                        } else {
                            pushed = Some(c);
                            state = State::Space;
                            break;
                        }
                    }
                    Some(c @ ('\'' | '"')) => state = State::Quote(c),
                    Some('\\') => {
                        back = State::Word;
                        state = State::Escape;
                    }
                    Some(c) if !PUNCTUATION.contains(c) => token.push(c),
                    Some(c) => {
                        pushed = Some(c);
                        state = State::Space;
                        if !token.is_empty() || quoted {
                            break;
                        }
                    }
                },
            }
        }
        if token.is_empty() && !quoted {
            return Some(out);
        }
        out.push(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(command: &str) -> Vec<Vec<String>> {
        split(command)
    }

    fn v(words: &[&[&str]]) -> Vec<Vec<String>> {
        words.iter().map(|segment| segment.iter().map(|w| w.to_string()).collect()).collect()
    }

    #[test]
    fn separators() {
        assert_eq!(s("cd build && make -j8; ls | wc -l"), v(&[&["cd", "build"], &["make", "-j8"], &["ls"], &["wc", "-l"]]));
        assert_eq!(s("a || b & c"), v(&[&["a"], &["b"], &["c"]]));
        assert_eq!(s("make\nninja"), v(&[&["make"], &["ninja"]]));
        assert_eq!(s("(cd x; make)"), v(&[&["cd", "x"], &["make"]]));
        assert_eq!(s("if true; then make; else ninja; fi"), v(&[&["true"], &["make"], &["ninja"]]));
        assert_eq!(s("for f in a b; do cargo build; done"), v(&[&["for", "f", "in", "a", "b"], &["cargo", "build"]]));
    }

    #[test]
    fn quotes_and_escapes() {
        assert_eq!(s(r#"echo "a b" 'c d' e\ f"#), v(&[&["echo", "a b", "c d", "e f"]]));
        assert_eq!(s(r#"echo "a \"b\" \$c \n""#), v(&[&["echo", r#"a "b" \$c \n"#]]));
        assert_eq!(s("echo 'make; ninja'"), v(&[&["echo", "make; ninja"]]));
        assert_eq!(s("bash -c 'cargo build && cargo test'"), v(&[&["bash", "-c", "cargo build && cargo test"]]));
        assert_eq!(s("make \\\n  all"), v(&[&["make", "all"]]));
        // An empty word ends the command, as it has nothing to start.
        assert_eq!(s("a '' b"), v(&[&["a"], &["b"]]));
    }

    #[test]
    fn redirections_are_no_arguments() {
        assert_eq!(s("make > log.txt 2>&1"), v(&[&["make"]]));
        assert_eq!(s("make 2>/dev/null all"), v(&[&["make", "all"]]));
        assert_eq!(s("make &> log all"), v(&[&["make", "all"]]));
        assert_eq!(s("sort < in >> out"), v(&[&["sort"]]));
        assert_eq!(s("cargo build 2>&1 | tail -5"), v(&[&["cargo", "build"], &["tail", "-5"]]));
    }

    #[test]
    fn comments() {
        assert_eq!(s("make # cargo build\nninja"), v(&[&["make"], &["ninja"]]));
        assert_eq!(s("# only a comment"), v(&[]));
        assert_eq!(s("echo '# no comment' x"), v(&[&["echo", "# no comment", "x"]]));
    }

    #[test]
    fn heredocs_are_taken_out() {
        assert_eq!(s("cat <<EOF > file\ncargo build\nEOF\nmake"), v(&[&["cat"], &["make"]]));
        assert_eq!(s("python3 - <<'PY'\nimport os\nos.system('make')\nPY"), v(&[&["python3", "-"]]));
        assert_eq!(s("cat <<-\"END\"\n\tgradle build\n\tEND\nninja"), v(&[&["cat"], &["ninja"]]));
        // Without its end it is no heredoc.
        assert_eq!(s("cat <<EOF\nmake"), v(&[&["cat"], &["make"]]));
    }

    #[test]
    fn command_substitution_outside_of_quotes_is_split() {
        assert_eq!(s("echo $(cargo build)"), v(&[&["echo", "$"], &["cargo", "build"]]));
        assert_eq!(s("x=`make all`"), v(&[&["x="], &["make", "all"]]));
        assert_eq!(s("echo \"$(cargo build)\""), v(&[&["echo", "$(cargo build)"]]));
    }

    #[test]
    fn open_quotes_fall_back_to_a_rough_split() {
        assert_eq!(s("echo 'open; make all"), v(&[&["echo", "'open"], &["make", "all"]]));
        assert_eq!(s("make \\"), v(&[&["make", "\\"]]));
    }
}
