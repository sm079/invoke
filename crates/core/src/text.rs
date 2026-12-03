//! Small text helpers shared by templates, plans and the runner.

/// Collapse runs of whitespace into single spaces and trim.
pub fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Remove characters Windows forbids in file names, collapse whitespace and
/// trim trailing spaces and dots.
pub fn sanitize_file_name(s: &str) -> String {
    let collapsed = collapse_whitespace(s);
    let cleaned: String =
        collapsed.chars().filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control()).collect();
    cleaned.trim_matches(|c| c == ' ' || c == '.').to_string()
}

/// Characters `sanitize_file_name` removed, for telling the user.
pub fn removed_file_name_chars(s: &str) -> Vec<char> {
    let mut out = Vec::new();
    for c in s.chars() {
        if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// Percent-encode everything except ASCII letters and digits, as UTF-8.
pub fn uri_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `path` if nothing exists there yet, otherwise the first free
/// `path_01`, `path_02`, ...
pub fn unique_path(path: &str) -> String {
    if !std::path::Path::new(path).exists() {
        return path.to_string();
    }
    (1..).map(|i| format!("{path}_{i:02}")).find(|p| !std::path::Path::new(p).exists()).expect("an unused suffix exists")
}

/// The most recently modified file directly inside `dir`, if there is one.
pub fn newest_file(dir: &str) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            meta.is_file().then(|| (meta.modified().ok(), e.path()))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, p)| p.to_string_lossy().into_owned())
}

/// Quote one argument for a Windows command line (CommandLineToArgvW rules).
pub fn quote_arg(s: &str) -> String {
    if !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c == '"') {
        return s.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in s.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// PowerShell single-quoted literal. PowerShell also treats the typographic
/// single quotes as quote characters, so those are doubled too.
pub fn ps_quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// Shorten to `max` characters, ending with "…".
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Does this look like a URL with a scheme?
pub fn looks_like_url(s: &str) -> bool {
    match s.split_once("://") {
        Some((scheme, rest)) => {
            !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) && !rest.is_empty()
        }
        None => false,
    }
}

/// Host of a URL, lower-cased, without `www.`.
pub fn url_host(s: &str) -> Option<String> {
    let (_, rest) = s.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?;
    let host = host.split(':').next()?.to_ascii_lowercase();
    Some(host.strip_prefix("www.").unwrap_or(&host).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from the AutoHotkey engine's self-test.
    #[test]
    fn quote_arg_cases() {
        assert_eq!(quote_arg("abc"), "abc");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg("C:\\My Dir\\"), "\"C:\\My Dir\\\\\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn ps_quote_cases() {
        assert_eq!(ps_quote("it's"), "'it''s'");
        assert_eq!(ps_quote("it\u{2019}s"), "'it\u{2019}\u{2019}s'");
    }

    #[test]
    fn uri_encode_utf8() {
        assert_eq!(uri_encode("a b/é"), "a%20b%2F%C3%A9");
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_file_name("  a:b/c?\n d. "), "abc d");
        assert_eq!(sanitize_file_name("Atlas: CLI"), "Atlas CLI");
        assert_eq!(removed_file_name_chars("Atlas: CLI"), vec![':']);
    }

    #[test]
    fn unique_path_suffixes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("proj");
        let ps = p.to_string_lossy().to_string();
        assert_eq!(unique_path(&ps), ps);
        std::fs::create_dir(&p).unwrap();
        assert_eq!(unique_path(&ps), format!("{ps}_01"));
        std::fs::create_dir(format!("{ps}_01")).unwrap();
        assert_eq!(unique_path(&ps), format!("{ps}_02"));
    }

    #[test]
    fn urls() {
        assert!(looks_like_url("https://example.com/x"));
        assert!(!looks_like_url("alice"));
        assert!(!looks_like_url("C:\\x"));
        assert_eq!(url_host("https://www.Example.com/watch?v=1").as_deref(), Some("example.com"));
        assert_eq!(url_host("https://music.example.com/x").as_deref(), Some("music.example.com"));
    }
}
