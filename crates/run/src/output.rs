//! Reading a job's output: lines (splitting on `\r` too, for progress bars),
//! progress and count regexes, and `::invoke` instructions from scripts.

use regex::Regex;
use std::io::Read;

pub fn read_lines(mut reader: Box<dyn Read + Send>, mut on_line: impl FnMut(String)) {
    let mut buf = [0u8; 8192];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                if !pending.is_empty() {
                    on_line(decode(&pending));
                    pending.clear();
                }
            } else {
                pending.push(b);
            }
        }
    }
    if !pending.is_empty() {
        on_line(decode(&pending));
    }
}

/// UTF-8 when valid; otherwise the bytes as Latin-1, which keeps ASCII
/// readable whatever code page the program used.
fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

#[derive(Debug, PartialEq)]
pub enum Effect {
    None,
    Notice(String),
    Open(String),
    Copy(String),
}

pub struct Parser {
    progress_re: Option<Regex>,
    count_re: Option<Regex>,
    pub progress: Option<f32>,
    pub count: u64,
}

impl Parser {
    pub fn new(progress_re: Option<Regex>, count_re: Option<Regex>) -> Parser {
        Parser { progress_re, count_re, progress: None, count: 0 }
    }

    pub fn feed(&mut self, line: &str) -> Effect {
        if let Some(cmd) = line.trim_start().strip_prefix("::invoke ") {
            let (verb, rest) = cmd.split_once(' ').unwrap_or((cmd, ""));
            let rest = rest.trim();
            return match verb {
                "progress" => {
                    self.progress = parse_progress(rest).or(self.progress);
                    Effect::None
                }
                "count" => {
                    if let Ok(n) = rest.parse() {
                        self.count = n;
                    }
                    Effect::None
                }
                "notice" => Effect::Notice(rest.to_string()),
                "open" => Effect::Open(rest.to_string()),
                "copy" => Effect::Copy(rest.to_string()),
                _ => Effect::None,
            };
        }
        if let Some(re) = &self.progress_re
            && let Some(c) = re.captures(line)
        {
            if let Some(p) = c.name("pct").and_then(|m| m.as_str().parse::<f32>().ok()) {
                self.progress = Some((p / 100.0).clamp(0.0, 1.0));
            } else if let (Some(d), Some(t)) =
                (c.name("done").and_then(|m| m.as_str().parse::<f32>().ok()), c.name("total").and_then(|m| m.as_str().parse::<f32>().ok()))
                && t > 0.0
            {
                self.progress = Some((d / t).clamp(0.0, 1.0));
            }
        }
        if let Some(re) = &self.count_re
            && re.is_match(line)
        {
            self.count += 1;
        }
        Effect::None
    }
}

fn parse_progress(s: &str) -> Option<f32> {
    if let Some(p) = s.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|p| (p / 100.0).clamp(0.0, 1.0));
    }
    let (d, t) = s.split_once('/')?;
    let (d, t) = (d.trim().parse::<f32>().ok()?, t.trim().parse::<f32>().ok()?);
    (t > 0.0).then(|| (d / t).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_carriage_returns() {
        let mut lines = Vec::new();
        read_lines(Box::new(std::io::Cursor::new(b"a\r\nb 10%\rb 20%\nc".to_vec())), |l| lines.push(l));
        assert_eq!(lines, vec!["a", "b 10%", "b 20%", "c"]);
    }

    #[test]
    fn parses_progress_and_instructions() {
        let mut p = Parser::new(Regex::new(r"^\[download\]\s+(?<pct>[\d.]+)%").ok(), Regex::new(r"^[A-Za-z]:\\").ok());
        p.feed("[download]  64.2% of 5.81MiB");
        assert!((p.progress.unwrap() - 0.642).abs() < 1e-4);
        p.feed(r"C:\Pics\a.jpg");
        p.feed("# C:\\Pics\\skipped.jpg");
        assert_eq!(p.count, 1);
        assert_eq!(p.feed("::invoke progress 3/4"), Effect::None);
        assert_eq!(p.progress, Some(0.75));
        assert_eq!(p.feed("::invoke notice Moved 3 files"), Effect::Notice("Moved 3 files".into()));
        p.feed("::invoke count 12");
        assert_eq!(p.count, 12);
        assert_eq!(p.feed("::invoke open D:\\old"), Effect::Open("D:\\old".into()));
    }
}
