use std::path::{Path, PathBuf};

/// A problem found while loading the home folder, tied to a file and,
/// where known, a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: PathBuf,
    pub line: Option<usize>,
    pub message: String,
}

impl Diagnostic {
    pub fn new(file: impl Into<PathBuf>, line: Option<usize>, message: impl Into<String>) -> Self {
        Self { file: file.into(), line, message: message.into() }
    }

    /// `commands\media\dl.toml, line 9: …`, with the path relative to `root`.
    pub fn display_relative(&self, root: &Path) -> String {
        let rel = self.file.strip_prefix(root).unwrap_or(&self.file);
        match self.line {
            Some(line) => format!("{}, line {}: {}", rel.display(), line, self.message),
            None => format!("{}: {}", rel.display(), self.message),
        }
    }
}

/// 1-based line number of a byte offset.
pub fn line_of(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    text.as_bytes()[..end].iter().filter(|&&b| b == b'\n').count() + 1
}

/// Line of the first occurrence of `needle`, if any. Used for fields whose
/// spans the TOML deserializer doesn't keep.
pub fn line_hint(text: &str, needle: &str) -> Option<usize> {
    text.find(needle).map(|i| line_of(text, i))
}

/// Turns "unknown field `agrs`, expected one of `run`, `args`" into a
/// message with a suggestion.
pub fn humanize_toml_error(message: &str) -> String {
    let message = message.trim();
    if let Some(rest) = message.strip_prefix("unknown field `") {
        if let Some((field, expected)) = rest.split_once('`') {
            let options: Vec<&str> = expected.split('`').skip(1).step_by(2).collect();
            let best = options
                .iter()
                .map(|o| (strsim::damerau_levenshtein(field, o), *o))
                .filter(|(d, _)| *d <= 2)
                .min();
            return match best {
                Some((_, o)) => format!("“{field}” isn't a setting. Did you mean “{o}”?"),
                None => format!("“{field}” isn't a setting here. Valid settings: {}.", options.join(", ")),
            };
        }
    }
    if let Some(rest) = message.strip_prefix("unknown variant `") {
        if let Some((value, expected)) = rest.split_once('`') {
            let options: Vec<&str> = expected.split('`').skip(1).step_by(2).collect();
            return format!("“{value}” isn't allowed here. Use one of: {}.", options.join(", "));
        }
    }
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_close_field() {
        let m = humanize_toml_error("unknown field `agrs`, expected one of `run`, `args`, `cwd`");
        assert_eq!(m, "“agrs” isn't a setting. Did you mean “args”?");
    }

    #[test]
    fn lists_fields_when_nothing_is_close() {
        let m = humanize_toml_error("unknown field `zzzz`, expected `run` or `args`");
        assert!(m.contains("Valid settings: run, args"), "{m}");
    }

    #[test]
    fn line_numbers() {
        assert_eq!(line_of("a\nb\nc", 0), 1);
        assert_eq!(line_of("a\nb\nc", 2), 2);
        assert_eq!(line_of("a\nb\nc", 4), 3);
    }
}
