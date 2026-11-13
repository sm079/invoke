//! Run history (`.state\history.jsonl`) and the frecency it feeds.
//!
//! An append-only JSON-lines file, so the palette and terminal runs can both
//! write to it without coordinating.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// Unix seconds.
    pub t: u64,
    pub name: String,
    pub input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub here: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

const FILE: &str = "history.jsonl";
const KEEP: usize = 5000;

pub fn append(data_dir: &Path, record: &Record) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(FILE);
    let mut line = serde_json::to_string(record).map_err(std::io::Error::other)?;
    line.push('\n');
    std::fs::OpenOptions::new().create(true).append(true).open(&path)?.write_all(line.as_bytes())?;
    // Keep the file bounded.
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 2_000_000 {
        let records = load(data_dir);
        let start = records.len().saturating_sub(KEEP);
        let text: String = records[start..].iter().filter_map(|r| serde_json::to_string(r).ok()).map(|l| l + "\n").collect();
        std::fs::write(&path, text)?;
    }
    Ok(())
}

pub fn load(data_dir: &Path) -> Vec<Record> {
    let Ok(text) = std::fs::read_to_string(data_dir.join(FILE)) else { return Vec::new() };
    text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// Frecency: each use adds 1 and decays with a 14-day half-life.
#[derive(Debug, Default, Clone)]
pub struct Usage {
    scores: HashMap<String, f64>,
    here: HashSet<(String, String)>,
    /// Most recent first, one per distinct input.
    pub recent: Vec<Record>,
}

const HALF_LIFE_DAYS: f64 = 14.0;

impl Usage {
    pub fn from_records(records: &[Record], now: u64) -> Usage {
        let mut usage = Usage::default();
        let mut seen = HashSet::new();
        for r in records {
            let days = now.saturating_sub(r.t) as f64 / 86_400.0;
            *usage.scores.entry(r.name.to_lowercase()).or_default() += 0.5f64.powf(days / HALF_LIFE_DAYS);
            if let Some(h) = &r.here {
                usage.here.insert((r.name.to_lowercase(), h.to_lowercase()));
            }
        }
        for r in records.iter().rev() {
            if seen.insert(r.input.clone()) {
                usage.recent.push(r.clone());
            }
        }
        usage
    }

    pub fn score(&self, name: &str) -> f64 {
        self.scores.get(&name.to_lowercase()).copied().unwrap_or(0.0)
    }

    pub fn used_here(&self, name: &str, here: &str) -> bool {
        self.here.contains(&(name.to_lowercase(), here.to_lowercase()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decays_and_dedupes() {
        let now = 100 * 86_400;
        let rec = |t: u64, name: &str, input: &str| Record {
            t,
            name: name.into(),
            input: input.into(),
            here: Some("D:\\x".into()),
            ok: Some(true),
        };
        let records = vec![rec(now - 14 * 86_400, "cmo", "cmo"), rec(now, "dl", "dl a"), rec(now, "cmo", "cmo")];
        let u = Usage::from_records(&records, now);
        assert!((u.score("cmo") - 1.5).abs() < 1e-9);
        assert!((u.score("DL") - 1.0).abs() < 1e-9);
        assert_eq!(u.recent.iter().map(|r| r.input.as_str()).collect::<Vec<_>>(), vec!["cmo", "dl a"]);
        assert!(u.used_here("cmo", "d:\\X"));
    }

    #[test]
    fn appends_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let r = Record { t: 1, name: "rp".into(), input: "rp".into(), here: None, ok: None };
        append(dir.path(), &r).unwrap();
        append(dir.path(), &r).unwrap();
        assert_eq!(load(dir.path()).len(), 2);
    }
}
