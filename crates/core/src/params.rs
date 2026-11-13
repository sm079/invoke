//! Declared parameters and the one parser shared by the palette, the CLI and
//! terminal shims.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::paths::expand_tilde;
use crate::text::looks_like_url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ParamKind {
    Word,
    Line,
    Text,
    Int,
    Url,
    Path,
    Choice,
    Flag,
    Passthrough,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub kind: ParamKind,
    pub many: bool,
    pub default: Option<Value>,
    pub optional: bool,
    pub help: Option<String>,
    pub named: bool,
    pub short: Option<char>,
    pub expand: Option<String>,
    pub values: Vec<String>,
    pub exists: bool,
}

impl Param {
    pub fn new(name: &str, kind: ParamKind) -> Self {
        Param {
            name: name.to_string(),
            kind,
            many: false,
            default: None,
            optional: false,
            help: None,
            named: false,
            short: None,
            expand: None,
            values: Vec::new(),
            exists: false,
        }
    }

    pub fn required(&self) -> bool {
        !self.optional && self.default.is_none() && !matches!(self.kind, ParamKind::Flag | ParamKind::Passthrough)
    }

    pub fn positional(&self) -> bool {
        !self.named && !matches!(self.kind, ParamKind::Flag | ParamKind::Passthrough)
    }

    fn option_name(&self) -> String {
        self.name.replace('_', "-")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Value {
    Str(String),
    List(Vec<String>),
    Bool(bool),
}

impl Value {
    /// The value as one string: lists are space-separated, `true` is "true".
    pub fn as_text(&self) -> String {
        match self {
            Value::Str(s) => s.clone(),
            Value::List(items) => items.join(" "),
            Value::Bool(true) => "true".to_string(),
            Value::Bool(false) => String::new(),
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Str(s) => !s.is_empty(),
            Value::List(items) => !items.is_empty(),
            Value::Bool(b) => *b,
        }
    }
}

pub type Args = IndexMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    Missing(String),
    UnknownOption(String),
    MissingValue(String),
    TooMany(String),
    Invalid { param: String, message: String },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Missing(p) => write!(f, "Needs {p}"),
            ParseError::UnknownOption(o) => write!(f, "“{o}” isn't an option of this command"),
            ParseError::MissingValue(o) => write!(f, "--{o} needs a value"),
            ParseError::TooMany(t) => write!(f, "Unexpected “{t}”: this command takes nothing more"),
            ParseError::Invalid { param, message } => write!(f, "{param}: {message}"),
        }
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub text: String,
    pub start: usize,
    pub quoted: bool,
}

/// Split on whitespace; double quotes group words and are removed.
/// Backslashes are literal, so Windows paths need no escaping.
pub fn tokenize(s: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = s.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut text = String::new();
        let mut in_quotes = false;
        let mut quoted = false;
        while let Some(&(_, c)) = chars.peek() {
            if c == '"' {
                in_quotes = !in_quotes;
                quoted = true;
                chars.next();
                continue;
            }
            if c.is_whitespace() && !in_quotes {
                break;
            }
            text.push(c);
            chars.next();
        }
        tokens.push(Token { text, start, quoted });
    }
    tokens
}

fn convert(p: &Param, raw: &str) -> Result<String, ParseError> {
    let invalid = |message: String| ParseError::Invalid { param: p.name.clone(), message };
    match p.kind {
        ParamKind::Int => raw
            .parse::<i64>()
            .map(|n| n.to_string())
            .map_err(|_| invalid(format!("“{raw}” isn't a whole number"))),
        ParamKind::Url => {
            if looks_like_url(raw) {
                Ok(raw.to_string())
            } else if let Some(expand) = &p.expand {
                Ok(expand.replace("{}", raw))
            } else {
                Err(invalid(format!("“{raw}” isn't a URL")))
            }
        }
        ParamKind::Word => match &p.expand {
            Some(expand) if !looks_like_url(raw) => Ok(expand.replace("{}", raw)),
            _ => Ok(raw.to_string()),
        },
        ParamKind::Path => {
            let path = expand_tilde(raw);
            if p.exists && !std::path::Path::new(&path).exists() {
                Err(invalid(format!("{raw} doesn't exist")))
            } else {
                Ok(path)
            }
        }
        ParamKind::Choice => p
            .values
            .iter()
            .find(|v| v.eq_ignore_ascii_case(raw))
            .cloned()
            .ok_or_else(|| invalid(format!("“{raw}” isn't one of {}", p.values.join(", ")))),
        ParamKind::Line | ParamKind::Text | ParamKind::Flag | ParamKind::Passthrough => Ok(raw.to_string()),
    }
}

fn store(args: &mut Args, p: &Param, value: String) {
    if p.many {
        match args.entry(p.name.clone()).or_insert_with(|| Value::List(Vec::new())) {
            Value::List(items) => items.push(value),
            other => *other = Value::List(vec![value]),
        }
    } else {
        args.insert(p.name.clone(), Value::Str(value));
    }
}

/// Parse the input that follows a command's name.
pub fn parse(params: &[Param], rest: &str) -> Result<Args, ParseError> {
    let tokens = tokenize(rest);
    let positional: Vec<&Param> = params.iter().filter(|p| p.positional()).collect();
    let passthrough = params.iter().find(|p| p.kind == ParamKind::Passthrough);
    let mut args = Args::new();
    let mut pos = 0usize;
    let mut i = 0usize;

    while i < tokens.len() {
        let t = &tokens[i];

        if !t.quoted && t.text == "--" {
            if let Some(pt) = passthrough {
                let rest: Vec<String> = tokens[i + 1..].iter().map(|t| t.text.clone()).collect();
                args.insert(pt.name.clone(), Value::List(rest));
                break;
            }
        }

        if !t.quoted && t.text.len() > 2 && t.text.starts_with("--") {
            let key = &t.text[2..];
            let (key, inline) = match key.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (key, None),
            };
            let Some(p) = params
                .iter()
                .find(|p| (p.kind == ParamKind::Flag || p.named) && p.option_name().eq_ignore_ascii_case(key))
            else {
                return Err(ParseError::UnknownOption(t.text.clone()));
            };
            if p.kind == ParamKind::Flag {
                args.insert(p.name.clone(), Value::Bool(true));
            } else {
                let value = match inline {
                    Some(v) => v,
                    None => {
                        i += 1;
                        tokens.get(i).map(|t| t.text.clone()).ok_or_else(|| ParseError::MissingValue(p.option_name()))?
                    }
                };
                let value = convert(p, &value)?;
                store(&mut args, p, value);
            }
            i += 1;
            continue;
        }

        if !t.quoted && t.text.len() == 2 && t.text.starts_with('-') {
            let c = t.text.chars().nth(1).unwrap();
            if let Some(p) = params.iter().find(|p| p.short == Some(c)) {
                if p.kind == ParamKind::Flag {
                    args.insert(p.name.clone(), Value::Bool(true));
                    i += 1;
                    continue;
                }
                i += 1;
                let value = tokens.get(i).map(|t| t.text.clone()).ok_or_else(|| ParseError::MissingValue(p.option_name()))?;
                let value = convert(p, &value)?;
                store(&mut args, p, value);
                i += 1;
                continue;
            }
        }

        let Some(p) = positional.get(pos) else {
            return Err(ParseError::TooMany(t.text.clone()));
        };
        match p.kind {
            ParamKind::Line | ParamKind::Text => {
                let raw = &rest[t.start..];
                let value = if p.kind == ParamKind::Line {
                    crate::text::collapse_whitespace(raw)
                } else {
                    raw.trim_end().to_string()
                };
                args.insert(p.name.clone(), Value::Str(value));
                break;
            }
            _ => {
                let value = convert(p, &t.text)?;
                store(&mut args, p, value);
                if !p.many {
                    pos += 1;
                }
            }
        }
        i += 1;
    }

    for p in params {
        if args.contains_key(&p.name) {
            continue;
        }
        if let Some(d) = &p.default {
            args.insert(p.name.clone(), d.clone());
        } else if p.required() {
            return Err(ParseError::Missing(p.name.clone()));
        }
    }
    Ok(args)
}

/// `fetch <targets...> [--stories] [-- <extra...>]`
pub fn usage(name: &str, params: &[Param]) -> String {
    let mut parts = vec![name.to_string()];
    let mut tail = Vec::new();
    for p in params {
        let label = if p.many { format!("{}...", p.name) } else { p.name.clone() };
        let piece = match p.kind {
            ParamKind::Flag => match p.short {
                Some(c) => format!("[-{c}|--{}]", p.option_name()),
                None => format!("[--{}]", p.option_name()),
            },
            ParamKind::Passthrough => {
                tail.push(format!("[-- <{}...>]", p.name));
                continue;
            }
            _ if p.named => {
                let inner = format!("--{} <{}>", p.option_name(), p.name);
                if p.required() { inner } else { format!("[{inner}]") }
            }
            _ => {
                if p.required() { format!("<{label}>") } else { format!("[{label}]") }
            }
        };
        parts.push(piece);
    }
    parts.extend(tail);
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(name: &str) -> Param {
        Param::new(name, ParamKind::Word)
    }

    #[test]
    fn tokenizer_groups_quotes_and_keeps_backslashes() {
        let t: Vec<String> = tokenize(r#"a "b c" D:\x\"#).into_iter().map(|t| t.text).collect();
        assert_eq!(t, vec!["a", "b c", r"D:\x\"]);
    }

    #[test]
    fn word_then_text_keeps_newlines() {
        let params = vec![word("name"), Param::new("notes", ParamKind::Text)];
        let args = parse(&params, "atlas-cli CLI for tiles.\n- serve --port 8\n").unwrap();
        assert_eq!(args["name"], Value::Str("atlas-cli".into()));
        assert_eq!(args["notes"], Value::Str("CLI for tiles.\n- serve --port 8".into()));
    }

    #[test]
    fn many_flags_and_passthrough() {
        let mut targets = word("targets");
        targets.many = true;
        targets.expand = Some("https://www.example.com/{}/".into());
        let params = vec![targets, Param::new("stories", ParamKind::Flag), Param::new("extra", ParamKind::Passthrough)];
        let args = parse(&params, "alice https://www.example.com/p/x/ --stories -- --range 1-5").unwrap();
        assert_eq!(
            args["targets"],
            Value::List(vec!["https://www.example.com/alice/".into(), "https://www.example.com/p/x/".into()])
        );
        assert_eq!(args["stories"], Value::Bool(true));
        assert_eq!(args["extra"], Value::List(vec!["--range".into(), "1-5".into()]));
        assert_eq!(usage("fetch", &params), "fetch <targets...> [--stories] [-- <extra...>]");
    }

    #[test]
    fn missing_and_invalid() {
        let mut urls = Param::new("urls", ParamKind::Url);
        urls.many = true;
        let params = vec![urls];
        assert_eq!(parse(&params, ""), Err(ParseError::Missing("urls".into())));
        assert!(matches!(parse(&params, "notaurl"), Err(ParseError::Invalid { .. })));
        assert!(matches!(parse(&params, "--nope"), Err(ParseError::UnknownOption(_))));
    }

    #[test]
    fn defaults_and_int() {
        let mut days = Param::new("days", ParamKind::Int);
        days.default = Some(Value::Str("30".into()));
        let params = vec![days];
        assert_eq!(parse(&params, "").unwrap()["days"], Value::Str("30".into()));
        assert_eq!(parse(&params, "7").unwrap()["days"], Value::Str("7".into()));
        assert!(parse(&params, "seven").is_err());
    }

    #[test]
    fn line_collapses() {
        let params = vec![Param::new("name", ParamKind::Line)];
        assert_eq!(parse(&params, "my  new\nproject").unwrap()["name"], Value::Str("my new project".into()));
    }

    #[test]
    fn too_many() {
        let params = vec![word("a")];
        assert_eq!(parse(&params, "x y"), Err(ParseError::TooMany("y".into())));
        assert_eq!(parse(&[], "x"), Err(ParseError::TooMany("x".into())));
    }
}
