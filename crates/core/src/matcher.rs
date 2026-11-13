//! Ranking results for what's typed so far.
//!
//! An exact name always comes first. Everything else is fuzzy-matched on
//! name and title, then nudged by frecency and by use from the same folder.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::history::Usage;
use crate::input::split;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Alias,
    Command,
    Builtin,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub title: String,
    pub group: String,
    pub kind: ItemKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub index: usize,
    pub score: i64,
    pub exact: bool,
    /// Character positions in the name that matched, for highlighting.
    pub indices: Vec<usize>,
}

pub struct Ranker {
    matcher: Matcher,
    buf: Vec<char>,
}

impl Default for Ranker {
    fn default() -> Self {
        Ranker { matcher: Matcher::new(Config::DEFAULT), buf: Vec::new() }
    }
}

impl Ranker {
    pub fn rank(&mut self, query: &str, items: &[Item], usage: &Usage, here: Option<&str>, limit: usize) -> Vec<Hit> {
        let (word, rest) = split(query);
        if word.is_empty() || word.starts_with('>') {
            return Vec::new();
        }
        let exact = items.iter().position(|i| i.name.eq_ignore_ascii_case(word));
        let mut hits = Vec::new();
        if let Some(i) = exact {
            hits.push(Hit { index: i, score: i64::MAX, exact: true, indices: (0..items[i].name.chars().count()).collect() });
            if !rest.trim().is_empty() {
                return hits;
            }
        }

        let pattern = Pattern::parse(word, CaseMatching::Ignore, Normalization::Smart);
        let lower = word.to_lowercase();
        // Short input is almost always an alias being typed: when any name
        // matches, ignore matches that are only in titles.
        let short = word.chars().count() <= 3;
        let any_name = short
            && items
                .iter()
                .enumerate()
                .any(|(i, it)| Some(i) != exact && pattern.score(Utf32Str::new(&it.name, &mut self.buf), &mut self.matcher).is_some());
        for (i, item) in items.iter().enumerate() {
            if Some(i) == exact {
                continue;
            }
            let name_score = pattern.score(Utf32Str::new(&item.name, &mut self.buf), &mut self.matcher);
            if any_name && name_score.is_none() {
                continue;
            }
            let title_score = pattern.score(Utf32Str::new(&item.title, &mut self.buf), &mut self.matcher);
            let base = match (name_score, title_score) {
                (None, None) => continue,
                (n, t) => (n.unwrap_or(0) as i64 * 2).max(t.unwrap_or(0) as i64),
            };
            let mut score = base;
            if item.name.to_lowercase().starts_with(&lower) {
                score += 200;
            }
            if item.kind == ItemKind::Builtin {
                score -= 100;
            }
            score += ((1.0 + usage.score(&item.name)).ln() * 40.0) as i64;
            if let Some(h) = here
                && usage.used_here(&item.name, h)
            {
                score += 30;
            }
            let mut idx: Vec<u32> = Vec::new();
            if name_score.is_some() {
                pattern.indices(Utf32Str::new(&item.name, &mut self.buf), &mut self.matcher, &mut idx);
            }
            idx.sort_unstable();
            idx.dedup();
            hits.push(Hit { index: i, score, exact: false, indices: idx.into_iter().map(|x| x as usize).collect() });
        }
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| items[a.index].name.len().cmp(&items[b.index].name.len()))
                .then_with(|| items[a.index].name.cmp(&items[b.index].name))
        });
        hits.truncate(limit);
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        let mk = |name: &str, title: &str| Item { name: name.into(), title: title.into(), group: "Aliases".into(), kind: ItemKind::Alias };
        vec![
            mk("cmd", "Edit config"),
            mk("cmo", "ComfyUI output"),
            mk("cm", "ComfyUI"),
            mk("cml", "ComfyUI LoRAs"),
            mk("rp", "Repos"),
            mk("dl", "Download audio"),
        ]
    }

    #[test]
    fn exact_first_then_prefix() {
        let mut r = Ranker::default();
        let hits = r.rank("cm", &items(), &Usage::default(), None, 10);
        assert!(hits[0].exact);
        assert_eq!(items()[hits[0].index].name, "cm");
        let names: Vec<String> = hits.iter().map(|h| items()[h.index].name.clone()).collect();
        assert!(names[1..4].iter().all(|n| n.starts_with("cm")), "{names:?}");
        assert!(!names.contains(&"rp".to_string()));
    }

    #[test]
    fn title_matches_and_frecency() {
        let mut r = Ranker::default();
        let hits = r.rank("audio", &items(), &Usage::default(), None, 10);
        assert_eq!(items()[hits[0].index].name, "dl");

        let now = crate::history::now();
        let rec = |name: &str| crate::history::Record { t: now, name: name.into(), input: name.into(), here: None, ok: None };
        let usage = Usage::from_records(&[rec("cml"), rec("cml"), rec("cml")], now);
        let hits = r.rank("cm", &items(), &usage, None, 10);
        assert_eq!(items()[hits[1].index].name, "cml");
    }

    #[test]
    fn short_input_prefers_names() {
        let mut r = Ranker::default();
        let mut list = items();
        list.push(Item { name: "invoke.reload".into(), title: "Reload commands".into(), group: "Invoke".into(), kind: ItemKind::Builtin });
        let hits = r.rank("cm", &list, &Usage::default(), None, 10);
        let names: Vec<&str> = hits.iter().map(|h| list[h.index].name.as_str()).collect();
        assert!(!names.contains(&"invoke.reload"), "{names:?}");
    }

    #[test]
    fn args_keep_only_exact() {
        let mut r = Ranker::default();
        let hits = r.rank("dl https://x", &items(), &Usage::default(), None, 10);
        assert_eq!(hits.len(), 1);
    }
}
