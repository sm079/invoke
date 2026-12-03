//! `{placeholder|filter}` templates. Parsed once when the home folder loads,
//! so typos are reported with a file and line instead of failing at run time.

use crate::params::Value;
use crate::text;

#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    pub source: String,
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Lit(String),
    Var(Placeholder),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Placeholder {
    pub path: Vec<String>,
    pub filters: Vec<Filter>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    Filename,
    Unique,
    Url,
    Lower,
    Latest,
    Join(String),
}

impl Template {
    pub fn parse(source: &str) -> Result<Template, String> {
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut chars = source.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            match c {
                '{' if chars.peek().map(|&(_, n)| n) == Some('{') => {
                    chars.next();
                    lit.push('{');
                }
                '{' => {
                    let start = i + 1;
                    let mut end = None;
                    for (j, d) in chars.by_ref() {
                        if d == '}' {
                            end = Some(j);
                            break;
                        }
                        if d == '{' {
                            return Err(format!("“{{” inside a placeholder in “{source}”. Write “{{{{” for a literal brace."));
                        }
                    }
                    let end = end.ok_or_else(|| format!("Unclosed “{{” in “{source}”. Write “{{{{” for a literal brace."))?;
                    let ph = Placeholder::parse(&source[start..end])?;
                    if !lit.is_empty() {
                        parts.push(Part::Lit(std::mem::take(&mut lit)));
                    }
                    parts.push(Part::Var(ph));
                }
                '}' if chars.peek().map(|&(_, n)| n) == Some('}') => {
                    chars.next();
                    lit.push('}');
                }
                '}' => return Err(format!("Unmatched “}}” in “{source}”. Write “}}}}” for a literal brace.")),
                _ => lit.push(c),
            }
        }
        if !lit.is_empty() {
            parts.push(Part::Lit(lit));
        }
        Ok(Template { source: source.to_string(), parts })
    }

    /// A template that is exactly one placeholder, like `"{urls}"`.
    pub fn single_placeholder(&self) -> Option<&Placeholder> {
        match self.parts.as_slice() {
            [Part::Var(p)] => Some(p),
            _ => None,
        }
    }

    pub fn placeholders(&self) -> impl Iterator<Item = &Placeholder> {
        self.parts.iter().filter_map(|p| match p {
            Part::Var(v) => Some(v),
            Part::Lit(_) => None,
        })
    }

    pub fn is_literal(&self) -> bool {
        self.placeholders().next().is_none()
    }
}

impl Placeholder {
    fn parse(inner: &str) -> Result<Placeholder, String> {
        let mut pieces = inner.split('|');
        let path_text = pieces.next().unwrap_or("").trim();
        if path_text.is_empty() {
            return Err("Empty placeholder “{}”. Write “{{}}” for literal braces.".to_string());
        }
        let path: Vec<String> = path_text.split('.').map(|s| s.trim().to_string()).collect();
        if path.iter().any(|s| s.is_empty() || !s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')) {
            return Err(format!("“{{{inner}}}” isn't a valid placeholder."));
        }
        let mut filters = Vec::new();
        for f in pieces {
            let f = f.trim();
            let (name, arg) = match f.split_once(':') {
                Some((n, a)) => (n.trim(), Some(a)),
                None => (f, None),
            };
            filters.push(match (name, arg) {
                ("filename", None) => Filter::Filename,
                ("unique", None) => Filter::Unique,
                ("url", None) => Filter::Url,
                ("lower", None) => Filter::Lower,
                ("latest", None) => Filter::Latest,
                ("join", Some(sep)) => Filter::Join(sep.to_string()),
                ("join", None) => Filter::Join(" ".to_string()),
                _ => {
                    let known = ["filename", "unique", "url", "lower", "latest", "join"];
                    let hint = known
                        .iter()
                        .map(|k| (strsim::levenshtein(name, k), *k))
                        .filter(|(d, _)| *d <= 2)
                        .min()
                        .map(|(_, k)| format!(" Did you mean “{k}”?"))
                        .unwrap_or_default();
                    return Err(format!("“{name}” isn't a filter.{hint} Filters: filename, unique, url, lower, latest, join."));
                }
            });
        }
        Ok(Placeholder { path, filters })
    }

    pub fn root(&self) -> &str {
        &self.path[0]
    }

    pub fn display(&self) -> String {
        self.path.join(".")
    }

    /// `unique` makes the whole text up to the end of this placeholder a
    /// free path, so `{vars.repos}\{name|unique}` checks the full path.
    pub fn makes_unique(&self) -> bool {
        self.filters.contains(&Filter::Unique)
    }

    /// `latest` treats the whole text up to the end of this placeholder as a
    /// folder and replaces it with the newest file in it.
    pub fn takes_latest(&self) -> bool {
        self.filters.contains(&Filter::Latest)
    }
}

/// Apply filters in order. `join` turns a list into text; the others apply
/// to each item of a list.
pub fn apply_filters(value: Value, filters: &[Filter]) -> Value {
    filters.iter().fold(value, |v, f| match (f, v) {
        (Filter::Join(sep), Value::List(items)) => Value::Str(items.join(sep)),
        (Filter::Join(_), other) => other,
        (f, Value::Str(s)) => Value::Str(apply_one(f, &s)),
        (f, Value::List(items)) => Value::List(items.iter().map(|s| apply_one(f, s)).collect()),
        (_, b @ Value::Bool(_)) => b,
    })
}

fn apply_one(f: &Filter, s: &str) -> String {
    match f {
        Filter::Filename => text::sanitize_file_name(s),
        // Applied to the whole text before it; see `Placeholder::makes_unique`
        // and `Placeholder::takes_latest`.
        Filter::Unique | Filter::Latest => s.to_string(),
        Filter::Url => text::uri_encode(s),
        Filter::Lower => s.to_lowercase(),
        Filter::Join(_) => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_parts() {
        let t = Template::parse(r"{vars.repos}\{name|filename|unique}").unwrap();
        assert_eq!(t.parts.len(), 3);
        let Part::Var(p) = &t.parts[2] else { panic!() };
        assert_eq!(p.path, vec!["name"]);
        assert_eq!(p.filters, vec![Filter::Filename, Filter::Unique]);
    }

    #[test]
    fn escapes_braces() {
        let t = Template::parse("a {{b}} c").unwrap();
        assert_eq!(t.parts, vec![Part::Lit("a {b} c".into())]);
        assert!(t.is_literal());
    }

    #[test]
    fn single_placeholder() {
        assert!(Template::parse("{urls}").unwrap().single_placeholder().is_some());
        assert!(Template::parse("x{urls}").unwrap().single_placeholder().is_none());
    }

    #[test]
    fn errors() {
        assert!(Template::parse("{oops").unwrap_err().contains("Unclosed"));
        assert!(Template::parse("oops}").unwrap_err().contains("Unmatched"));
        assert!(Template::parse("{q|ulr}").unwrap_err().contains("Did you mean “url”"));
        assert!(Template::parse("{}").unwrap_err().contains("Empty"));
        assert!(Template::parse("{d|lates}").unwrap_err().contains("Did you mean “latest”"));
    }

    #[test]
    fn filters() {
        let v = apply_filters(Value::Str("a b".into()), &[Filter::Url]);
        assert_eq!(v, Value::Str("a%20b".into()));
        let v = apply_filters(Value::List(vec!["A".into(), "B".into()]), &[Filter::Lower, Filter::Join(",".into())]);
        assert_eq!(v, Value::Str("a,b".into()));
    }
}
