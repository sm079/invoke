//! What the typed input refers to.

use crate::model::{Entry, Home, is_builtin};
use crate::params::{self, Args, ParseError, tokenize};

#[derive(Debug)]
pub enum Resolution<'a> {
    Empty,
    /// `> text`: run once in PowerShell.
    Shell(String),
    Builtin {
        name: String,
        arg: String,
    },
    /// `input` is the effective input; for pasted links it gains the command's name.
    Entry {
        entry: &'a Entry,
        args: Args,
        input: String,
    },
    Invalid {
        entry: &'a Entry,
        error: ParseError,
    },
    Unknown(String),
}

/// The first word and everything after the whitespace that follows it.
pub fn split(input: &str) -> (&str, &str) {
    let s = input.trim_start();
    match s.find(char::is_whitespace) {
        Some(i) => {
            let rest = &s[i..];
            let rest = rest.trim_start_matches([' ', '\t']);
            let rest = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n')).unwrap_or(rest);
            (&s[..i], rest)
        }
        None => (s, ""),
    }
}

/// Entries whose `accepts` patterns match every token of the input.
pub fn recognizers<'a>(home: &'a Home, input: &str) -> Vec<&'a Entry> {
    let tokens = tokenize(input);
    if tokens.is_empty() {
        return Vec::new();
    }
    home.entries.iter().filter(|e| !e.accepts.is_empty() && tokens.iter().all(|t| e.accepts.iter().any(|r| r.matches(&t.text)))).collect()
}

pub fn resolve<'a>(home: &'a Home, input: &str) -> Resolution<'a> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Resolution::Empty;
    }
    if let Some(script) = trimmed.strip_prefix('>') {
        return Resolution::Shell(script.trim().to_string());
    }
    let (name, rest) = split(trimmed);
    if is_builtin(name) {
        return Resolution::Builtin { name: name.to_lowercase(), arg: rest.trim().to_string() };
    }
    if let Some(entry) = home.find(name) {
        return match params::parse(&entry.params, rest) {
            Ok(args) => Resolution::Entry { entry, args, input: trimmed.to_string() },
            Err(error) => Resolution::Invalid { entry, error },
        };
    }
    if let Some(entry) = recognizers(home, trimmed).into_iter().next() {
        return match params::parse(&entry.params, trimmed) {
            Ok(args) => Resolution::Entry { entry, args, input: format!("{} {trimmed}", entry.name) },
            Err(error) => Resolution::Invalid { entry, error },
        };
    }
    Resolution::Unknown(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_name_and_rest() {
        assert_eq!(split("  dl a b"), ("dl", "a b"));
        assert_eq!(split("note name\nnotes"), ("note", "name\nnotes"));
        assert_eq!(split("cmo"), ("cmo", ""));
        assert_eq!(split("note\nnotes"), ("note", "notes"));
    }
}
