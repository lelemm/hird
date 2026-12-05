//! The language and token roles for transcript Markdown fences.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Role { Text, Comment, String, Number, Keyword, Type }

const KEYWORDS: &[&str] = &[
    "let", "mut", "fn", "if", "else", "return", "while", "for", "in", "match", "struct", "enum", "impl", "pub", "use",
    "as", "const", "async", "await", "def", "class", "import", "from", "function", "var", "true", "false", "None",
    "Some", "Ok", "Err", "self", "Self", "loop", "break", "continue", "type", "interface", "export",
    "then", "elif", "fi", "do", "done", "case", "esac", "local",
];

/// Languages recognized by the lightweight transcript highlighter and their line comments.
pub fn syntax(lang: &str) -> Option<&'static [&'static str]> {
    let tag = lang.split_whitespace().next()?.to_ascii_lowercase();
    match tag.as_str() {
        "rust" | "rs" | "ts" | "typescript" | "tsx" | "js" | "javascript" | "jsx"
        | "c" | "cpp" | "c++" | "cs" | "csharp" | "java" | "go" | "swift" | "kotlin" => Some(&["//"]),
        "bash" | "sh" | "shell" | "zsh" | "fish" | "python" | "py" | "ruby" | "rb"
        | "powershell" | "ps1" | "toml" | "yaml" | "yml" => Some(&["#"]),
        "sql" | "lua" => Some(&["--"]),
        "json" | "css" | "html" | "xml" => Some(&[]),
        _ => None,
    }
}

fn quoted_end(text: &str, quote: char) -> usize {
    let mut escaped = false;
    for (i, ch) in text.char_indices().skip(1) {
        if !escaped && ch == quote {
            return i + ch.len_utf8();
        }
        escaped = !escaped && ch == '\\';
    }
    text.len()
}

/// One logical line's highlighted spans. Adjacent plain punctuation remains plain.
pub fn tokens<'a>(comments: &'static [&'static str], mut rest: &'a str) -> impl Iterator<Item = (&'a str, Role)> {
    std::iter::from_fn(move || {
        let ch = rest.chars().next()?;
        let (len, role) = if comments.iter().any(|prefix| rest.starts_with(*prefix)) {
            (rest.len(), Role::Comment)
        } else if matches!(ch, '"' | '\'') {
            (quoted_end(rest, ch), Role::String)
        } else if ch.is_ascii_digit() {
            let end = rest.find(|ch| !unicode_ident::is_xid_continue(ch) && ch != '.').unwrap_or(rest.len());
            (end, Role::Number)
        } else if unicode_ident::is_xid_start(ch) || ch == '_' || ch == '$' {
            let end = rest.char_indices().skip(1)
                .find(|(_, ch)| !unicode_ident::is_xid_continue(*ch) && *ch != '$')
                .map_or(rest.len(), |(i, _)| i);
            let word = &rest[..end];
            let ink = if KEYWORDS.contains(&word) {
                Role::Keyword
            } else if ch.is_uppercase() || ["u32", "usize", "i32", "u8", "str", "String"].contains(&word) {
                Role::Type
            } else {
                Role::Text
            };
            (end, ink)
        } else {
            (ch.len_utf8(), Role::Text)
        };
        let (token, tail) = rest.split_at(len);
        rest = tail;
        Some((token, role))
    })
}
