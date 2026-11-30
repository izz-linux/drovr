//! Skills: the `## Always load` links in standing files, editing them, and
//! the index of the skills nothing links.

use crate::config::{expand_tilde, Config};
use std::path::{Path, PathBuf};

pub const ALWAYS_LOAD: &str = "## Always load";

pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub chars: usize,
}

/// The line range of the `## Always load` section: the heading, then up to
/// the next `#` heading.
fn section(lines: &[&str]) -> Option<(usize, usize)> {
    let start = lines.iter().position(|l| l.trim() == ALWAYS_LOAD)?;
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('#'))
        .map_or(lines.len(), |i| start + 1 + i);
    Some((start, end))
}

fn link_name(line: &str) -> Option<&str> {
    let name = line.trim().strip_prefix(['-', '*'])?.trim();
    (!name.is_empty()).then_some(name)
}

/// The `- <name>` lines under `## Always load`, in order, once each.
pub fn links(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = vec![];
    if let Some((start, end)) = section(&lines) {
        for name in lines[start + 1..end].iter().filter_map(|l| link_name(l)) {
            if !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// `text` with `name` linked (or not) under `## Always load`.
pub fn set_link(text: &str, name: &str, add: bool) -> String {
    if add == links(text).iter().any(|n| n == name) {
        return text.to_string();
    }
    let plain: Vec<&str> = text.lines().collect();
    let mut owned: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let bounds = section(&plain);
    if add {
        let Some((start, end)) = bounds else {
            let mut out = text.trim_end().to_string();
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&format!("{ALWAYS_LOAD}\n\n- {name}\n"));
            return out;
        };
        let at = (start + 1..end)
            .rev()
            .find(|&i| link_name(plain[i]).is_some())
            .map_or(start + 1, |i| i + 1);
        if !owned[at - 1].ends_with('\n') {
            owned[at - 1].push('\n');
        }
        owned.insert(at, format!("- {name}\n"));
        return owned.concat();
    }
    let Some((start, end)) = bounds else {
        return text.to_string();
    };
    let mut drop: Vec<usize> = (start + 1..end)
        .filter(|&i| link_name(plain[i]) == Some(name))
        .collect();
    let others = (start + 1..end).any(|i| !drop.contains(&i) && !plain[i].trim().is_empty());
    if !others {
        drop.extend(start..end);
    }
    let mut keep: Vec<String> = owned
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !drop.contains(i))
        .map(|(_, l)| l)
        .collect();
    if !others && end >= plain.len() {
        while keep.last().is_some_and(|l| l.trim().is_empty()) {
            keep.pop();
        }
        if let Some(last) = keep.last_mut() {
            if !last.ends_with('\n') {
                last.push('\n');
            }
        }
    }
    keep.concat()
}

/// Lowercase letters, digits and dashes, not starting with a dash, up to 64.
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
}

pub(crate) fn skills_dir(cfg: &Config) -> PathBuf {
    PathBuf::from(expand_tilde(&cfg.retro.skills_dir))
}

/// The skills you have, by name.
pub fn names(cfg: &Config) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(skills_dir(cfg))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("SKILL.md").is_file())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

fn description(raw: &str) -> String {
    let mut lines = raw.trim_start_matches('\u{feff}').trim_start().lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return String::new();
    }
    for line in lines {
        if line.trim_end() == "---" {
            break;
        }
        if let Some(v) = line.strip_prefix("description:") {
            return v.trim().trim_matches(['"', '\'']).to_string();
        }
    }
    String::new()
}

/// Every skill, by name, with its description and size.
pub fn all(cfg: &Config) -> Vec<Skill> {
    let dir = skills_dir(cfg);
    names(cfg)
        .into_iter()
        .map(|name| {
            let path = dir.join(&name).join("SKILL.md");
            let raw = std::fs::read_to_string(&path).unwrap_or_default();
            Skill {
                description: description(&raw),
                chars: raw.chars().count(),
                name,
                path,
            }
        })
        .collect()
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

pub(crate) fn is_standing(cfg: &Config, path: &Path) -> bool {
    cfg.defaults
        .instructions
        .iter()
        .any(|f| same_file(Path::new(&expand_tilde(f)), path))
}

/// The links in every standing file, as (file, skill name). One level only:
/// a linked skill's own links are not followed. A name is listed once, and a
/// link to a standing file itself is dropped.
pub fn linked(cfg: &Config) -> Vec<(String, String)> {
    let dir = skills_dir(cfg);
    let mut out: Vec<(String, String)> = vec![];
    for file in &cfg.defaults.instructions {
        let Ok(raw) = std::fs::read_to_string(expand_tilde(file)) else {
            continue;
        };
        for name in links(&raw) {
            let standing = is_standing(cfg, &dir.join(&name).join("SKILL.md"));
            if !standing && !out.iter().any(|(_, n)| *n == name) {
                out.push((file.clone(), name));
            }
        }
    }
    out
}

/// The skills no standing file loads, one line each, so an agent can read
/// the ones that fit its work. The lines stop at `max_chars`.
pub fn index(cfg: &Config, max_chars: usize) -> String {
    let linked: Vec<String> = linked(cfg).into_iter().map(|(_, n)| n).collect();
    let rest: Vec<Skill> = all(cfg)
        .into_iter()
        .filter(|s| !linked.contains(&s.name) && !is_standing(cfg, &s.path))
        .collect();
    if rest.is_empty() {
        return String::new();
    }
    let mut out = String::from("## Skills\n\nRead a skill's file before working in its area.\n");
    let mut used = 0;
    for (i, s) in rest.iter().enumerate() {
        let line = format!("- {}: {} ({})\n", s.name, s.description, s.path.display());
        used += line.chars().count();
        if used > max_chars {
            out.push_str(&format!(
                "- and {} more in {}\n",
                rest.len() - i,
                skills_dir(cfg).display()
            ));
            break;
        }
        out.push_str(&line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("drovr-skills-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn skill(dir: &Path, name: &str, body: &str) {
        std::fs::create_dir_all(dir.join(name)).unwrap();
        std::fs::write(dir.join(name).join("SKILL.md"), body).unwrap();
    }

    #[test]
    fn links_reads_the_section() {
        for (text, want) in [
            ("# Rules\nbe nice\n", vec![]),
            ("## Always load\n- a\n- b\n", vec!["a", "b"]),
            ("## Always load\n- a\n- b\n- a\n", vec!["a", "b"]),
            ("## Always load\n- a\n\n## Other\n- b\n", vec!["a"]),
            ("## Always load\n*   a  \n  -  b\n", vec!["a", "b"]),
        ] {
            assert_eq!(links(text), want, "{text:?}");
        }
    }

    #[test]
    fn set_link_adds_and_removes() {
        for (text, name, add, want) in [
            (
                "# Rules\nbe nice\n",
                "a",
                true,
                "# Rules\nbe nice\n\n## Always load\n\n- a\n",
            ),
            ("## Always load\n- a\n", "a", true, "## Always load\n- a\n"),
            (
                "## Always load\n- a\n\n## Other\nx\n",
                "b",
                true,
                "## Always load\n- a\n- b\n\n## Other\nx\n",
            ),
            (
                "## Always load\n- a\n- b\n",
                "a",
                false,
                "## Always load\n- b\n",
            ),
            (
                "# Rules\n\n## Always load\n\n- a\n",
                "a",
                false,
                "# Rules\n",
            ),
            (
                "# Rules\n\n## Always load\n- a\n\n## Other\nx\n",
                "a",
                false,
                "# Rules\n\n## Other\nx\n",
            ),
            ("# Rules\n", "a", false, "# Rules\n"),
        ] {
            assert_eq!(set_link(text, name, add), want, "{text:?} {name} {add}");
        }
    }

    #[test]
    fn linked_is_one_level() {
        let d = tmp("linked");
        let skills = d.join("skills");
        let standing = d.join("standing.md");
        skill(&skills, "a", "## Always load\n- b\n");
        skill(&skills, "b", "b");
        skill(&skills, "self", "x");
        std::fs::write(&standing, "## Always load\n- a\n- self\n- a\n").unwrap();
        let mut cfg = Config::default();
        cfg.retro.skills_dir = skills.to_string_lossy().to_string();
        cfg.defaults.instructions = vec![
            standing.to_string_lossy().to_string(),
            skills.join("self/SKILL.md").to_string_lossy().to_string(),
        ];
        let got = linked(&cfg);
        assert_eq!(
            got,
            vec![(cfg.defaults.instructions[0].clone(), "a".to_string())]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn index_lists_only_unlinked() {
        let d = tmp("index");
        let skills = d.join("skills");
        let standing = d.join("standing.md");
        skill(&skills, "a", "---\nname: a\ndescription: Does a\n---\nbody");
        skill(&skills, "b", "---\ndescription: \"Does b\"\n---\nbody");
        skill(&skills, "c", "no front matter");
        std::fs::write(&standing, "## Always load\n- a\n").unwrap();
        let mut cfg = Config::default();
        cfg.retro.skills_dir = skills.to_string_lossy().to_string();
        cfg.defaults.instructions = vec![standing.to_string_lossy().to_string()];
        let full = index(&cfg, 10_000);
        assert!(full.starts_with("## Skills\n\nRead a skill's file before working in its area.\n"));
        assert_eq!(
            full.lines().filter(|l| l.starts_with("- ")).count(),
            2,
            "{full}"
        );
        assert!(full.contains("- b: Does b ("));
        assert!(full.contains("- c:  ("));
        assert!(!full.contains("- a:"));
        let line_len = full
            .lines()
            .find(|l| l.starts_with("- b"))
            .unwrap()
            .chars()
            .count();
        let cut = index(&cfg, line_len + 1);
        assert!(cut.contains("- b: Does b"));
        assert!(cut.contains("- and 1 more in "), "{cut}");
        std::fs::write(&standing, "## Always load\n- a\n- b\n- c\n").unwrap();
        assert_eq!(index(&cfg, 10_000), "");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn all_reads_descriptions() {
        let d = tmp("all");
        skill(&d, "a", "---\ndescription: Does a\n---\nx");
        skill(&d, "b", "plain");
        let mut cfg = Config::default();
        cfg.retro.skills_dir = d.to_string_lossy().to_string();
        let got: Vec<(String, String)> = all(&cfg)
            .into_iter()
            .map(|s| (s.name, s.description))
            .collect();
        assert_eq!(
            got,
            vec![("a".into(), "Does a".into()), ("b".into(), "".into())]
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
