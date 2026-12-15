//! What a command runs, for script groups (P752): consecutive commands of one language fold
//! into one line — "Ran 5 python scripts · 2 failed" — instead of a column of unreadable
//! command lines.
//!
//! The language is read from the command text alone: the interpreter of its first segment
//! that runs one (`cd x && python3 -c …` is python), past a shell wrapper (`/bin/bash -lc '…'`),
//! environment assignments and runners (`sudo`, `timeout 30`, `uv run`). A command that runs
//! no known interpreter is a script of its shell (`bash` unless a wrapper names another).

/// The language a command runs: `python`, `node`, `bun`, `deno`, `ruby`, `perl`, `php`,
/// `PowerShell`, or its shell (`bash`, `zsh`, `sh`, `cmd`).
pub fn language(command: &str) -> &'static str {
    of(command, "bash", 0)
}

fn of(command: &str, shell: &'static str, depth: u8) -> &'static str {
    let segments = segments(command);
    // A shell wrapper around the whole command: read what it runs.
    if depth < 3
        && let [words] = segments.as_slice()
        && let Some((inner, outer)) = wrapped(words)
    {
        return of(&inner, outer, depth + 1);
    }
    for words in &segments {
        if let Some(lang) = head(words).and_then(|h| interpreter(&h)) {
            return lang;
        }
    }
    shell
}

/// `bash -lc '…'`, `pwsh -Command '…'`, `cmd /c …`: the inner command and its shell.
fn wrapped(words: &[String]) -> Option<(String, &'static str)> {
    let name = basename(words.first()?);
    let shell = match name.as_str() {
        "bash" => "bash",
        "zsh" => "zsh",
        "sh" | "dash" => "sh",
        "pwsh" | "powershell" => "PowerShell",
        "cmd" => "cmd",
        _ => return None,
    };
    let rest = &words[1..];
    let at = rest.iter().position(|w| match shell {
        "PowerShell" => w.eq_ignore_ascii_case("-command") || w.eq_ignore_ascii_case("-c"),
        "cmd" => w.eq_ignore_ascii_case("/c") || w.eq_ignore_ascii_case("/k"),
        _ => w.starts_with('-') && !w.starts_with("--") && w.contains('c'),
    })?;
    let inner = rest[at + 1..].join(" ");
    (!inner.trim().is_empty()).then_some((inner, shell))
}

/// The program a segment runs, past assignments, keywords and runners.
fn head(words: &[String]) -> Option<String> {
    let mut i = 0;
    while let Some(w) = words.get(i) {
        let b = basename(w);
        let skip_args = |i: &mut usize| {
            *i += 1;
            while words.get(*i).is_some_and(|w| w.starts_with('-')) {
                *i += 1;
            }
        };
        match b.as_str() {
            _ if is_assignment(w) => i += 1,
            "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "(" | "time" | "exec" | "command"
            | "builtin" | "nohup" | "xvfb-run" => i += 1,
            "sudo" | "env" | "nice" | "ionice" | "stdbuf" => skip_args(&mut i),
            "timeout" => {
                skip_args(&mut i);
                i += 1; // the duration
            }
            "uv" | "poetry" | "pipenv" | "pdm" | "rye" | "hatch" if words.get(i + 1).is_some_and(|w| w == "run") => {
                // Its options may take values (`--with requests`): the program is the first
                // interpreter after `run`, else the first word that is not an option.
                if let Some(found) = words[i + 2..].iter().map(|w| basename(w)).find(|b| interpreter(b).is_some()) {
                    return Some(found);
                }
                i += 1;
                skip_args(&mut i);
            }
            _ => return Some(b),
        }
    }
    None
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit())
    })
}

/// A program's name: no directory, no `.exe`, lower case.
fn basename(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word).to_ascii_lowercase();
    name.strip_suffix(".exe").map_or(name.clone(), str::to_owned)
}

fn interpreter(name: &str) -> Option<&'static str> {
    let versioned = |base: &str| name.strip_prefix(base).is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'));
    Some(match name {
        _ if versioned("python") || versioned("pypy") => "python",
        "py" | "ipython" => "python",
        "node" | "nodejs" | "tsx" | "ts-node" | "npx" => "node",
        "bun" | "bunx" => "bun",
        "deno" => "deno",
        _ if versioned("ruby") => "ruby",
        "perl" => "perl",
        _ if versioned("php") => "php",
        "pwsh" | "powershell" => "PowerShell",
        _ => return None,
    })
}

/// The command's simple commands as words, split at `&&`, `||`, `;`, `|`, `&`, newlines and
/// parentheses outside quotes. Here-document bodies are skipped.
fn segments(command: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut quoted = false; // the word had quotes (an empty `''` is still a word)
    let mut heredocs: Vec<String> = Vec::new();
    let mut chars = command.chars().peekable();
    let end_word = |word: &mut String, quoted: &mut bool, words: &mut Vec<String>| {
        if !word.is_empty() || *quoted {
            words.push(std::mem::take(word));
        }
        *quoted = false;
    };
    let end_segment = |words: &mut Vec<String>, out: &mut Vec<Vec<String>>| {
        if !words.is_empty() {
            out.push(std::mem::take(words));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    word.push(c);
                }
            }
            '"' => {
                quoted = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            if let Some(n) = chars.next() {
                                if !matches!(n, '"' | '\\' | '$' | '`') {
                                    word.push('\\');
                                }
                                word.push(n);
                            }
                        }
                        _ => word.push(c),
                    }
                }
            }
            '\\' => {
                if let Some(n) = chars.next()
                    && n != '\n'
                {
                    word.push(n);
                }
            }
            '<' if chars.peek() == Some(&'<') => {
                chars.next();
                if chars.peek() == Some(&'<') {
                    // `<<<` is a here-string: its word follows as usual.
                    chars.next();
                    end_word(&mut word, &mut quoted, &mut words);
                    continue;
                }
                if chars.peek() == Some(&'-') {
                    chars.next();
                }
                while chars.peek().is_some_and(|c| *c == ' ' || *c == '\t') {
                    chars.next();
                }
                let mut delimiter = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || matches!(c, ';' | '&' | '|' | ')') {
                        break;
                    }
                    chars.next();
                    if !matches!(c, '\'' | '"') {
                        delimiter.push(c);
                    }
                }
                end_word(&mut word, &mut quoted, &mut words);
                if !delimiter.is_empty() {
                    heredocs.push(delimiter);
                }
            }
            '\n' => {
                end_word(&mut word, &mut quoted, &mut words);
                end_segment(&mut words, &mut out);
                // The bodies of the here-documents opened on that line.
                for delimiter in std::mem::take(&mut heredocs) {
                    let mut line = String::new();
                    loop {
                        match chars.next() {
                            None => break,
                            Some('\n') => {
                                if line.trim() == delimiter {
                                    break;
                                }
                                line.clear();
                            }
                            Some(c) => line.push(c),
                        }
                    }
                }
            }
            ';' | '&' | '|' | '(' | ')' => {
                end_word(&mut word, &mut quoted, &mut words);
                end_segment(&mut words, &mut out);
            }
            c if c.is_whitespace() => end_word(&mut word, &mut quoted, &mut words),
            c => word.push(c),
        }
    }
    end_word(&mut word, &mut quoted, &mut words);
    end_segment(&mut words, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::language;

    #[test]
    fn reads_the_interpreter_past_cd_wrappers_and_runners() {
        for (command, lang) in [
            ("python3 -I -c \"import json; print(1)\"", "python"),
            ("cd /tmp/agyprobe; python3 -I -c \" import os\"", "python"),
            ("cd ~/.gemini/brain && grep -r foo . | head", "bash"),
            ("ls | head -30", "bash"),
            ("/bin/bash -lc 'cd /repo && node scripts/x.mjs'", "node"),
            ("/bin/zsh -lc 'git status'", "zsh"),
            ("bun run build", "bun"),
            ("bunx tsc --noEmit", "bun"),
            ("npx vitest run", "node"),
            ("FOO=1 timeout 30 python3.12 x.py", "python"),
            ("sudo -E uv run python -m pytest", "python"),
            ("uv run --with requests python x.py", "python"),
            ("for f in *.py; do python3 \"$f\"; done", "python"),
            ("\"C:\\Program Files\\PowerShell\\7\\pwsh.exe\" -Command 'Get-ChildItem'", "PowerShell"),
            ("pwsh -Command 'python x.py'", "python"),
            ("cmd /c dir", "cmd"),
            ("mkdir -p /tmp/w && cat > /tmp/w/x.py <<'EOF'\nimport os  # don't\nnode = 1\nEOF\nls /tmp/w", "bash"),
            ("python3 - <<'EOF'\nprint('it''s')\nEOF", "python"),
            ("deno run x.ts", "deno"),
            ("", "bash"),
        ] {
            assert_eq!(language(command), lang, "{command}");
        }
    }
}
