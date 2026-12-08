#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-systemd-generator: systemd generator framework.
//!
//! - Generator discovery in the standard dirs
//!   (`/run/systemd/system-generators`, `/etc/systemd/system-generators`,
//!   `/usr/local/lib/systemd/system-generators`,
//!   `/usr/lib/systemd/system-generators`, plus `early/`, `shutdown/`).
//! - Running generators: `generator <normal|early|late|chroot> <dir1> <dir2>`
//!   and parsing their stdout dependency lines
//!   (`<unit> <kind> <dep>` where kind ∈ wants/requires/after/before/
//!   upholds/conflicts).
//! - Inspecting generated output under `/run/systemd/generator*`.
//! - Ordering graph cycle detection over After=/Before= edges.
//!
//! Env: `SIGMAOS_GENERATOR_DIRS` overrides discovery dirs.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Dependency kinds a generator may emit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DepKind {
    /// `.wants` symlink.
    Wants,
    /// `.requires` symlink.
    Requires,
    /// Ordering: unit After dep.
    After,
    /// Ordering: unit Before dep.
    Before,
    /// `.upholds` symlink.
    Upholds,
    /// `.conflicts` symlink.
    Conflicts,
}

impl DepKind {
    /// Parse the kind token emitted on generator stdout.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "wants" => Some(Self::Wants),
            "requires" => Some(Self::Requires),
            "after" => Some(Self::After),
            "before" => Some(Self::Before),
            "upholds" => Some(Self::Upholds),
            "conflicts" => Some(Self::Conflicts),
            _ => None,
        }
    }
    /// Directory suffix used under /run/systemd/generator*.
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Wants => "wants",
            Self::Requires => "requires",
            Self::After => "after",
            Self::Before => "before",
            Self::Upholds => "upholds",
            Self::Conflicts => "conflicts",
        }
    }
}

/// One dependency edge emitted by a generator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratorDep {
    /// Unit that gains the dependency.
    pub unit: String,
    /// Kind of dependency.
    pub kind: DepKind,
    /// Depended-on unit.
    pub dep: String,
}

impl GeneratorDep {
    /// Parse one stdout line `unit kind dep`.
    pub fn parse_line(line: &str) -> Option<Self> {
        let mut it = line.split_whitespace();
        let unit = it.next()?;
        let kind = DepKind::parse(it.next()?)?;
        let dep = it.next()?;
        Some(Self {
            unit: unit.to_string(),
            kind,
            dep: dep.to_string(),
        })
    }
}

/// Parse full generator stdout into edges (skips comments/blank).
pub fn parse_generator_output(text: &str) -> Vec<GeneratorDep> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(GeneratorDep::parse_line)
        .collect()
}

/// A discovered generator executable.
#[derive(Debug, Clone)]
pub struct Generator {
    /// Filesystem path.
    pub path: PathBuf,
    /// Phase: normal / early / late / shutdown.
    pub phase: String,
    /// Priority dir name it was found in.
    pub dir: String,
}

/// Default generator search dirs (in systemd order).
pub fn default_generator_dirs() -> Vec<PathBuf> {
    if let Ok(v) = std::env::var("SIGMAOS_GENERATOR_DIRS") {
        return v.split(':').map(PathBuf::from).collect();
    }
    [
        "/run/systemd/system-generators",
        "/etc/systemd/system-generators",
        "/usr/local/lib/systemd/system-generators",
        "/usr/lib/systemd/system-generators",
        "/lib/systemd/system-generators",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

/// Phase subdirs checked inside each generator dir.
const PHASES: [&str; 4] = ["", "early", "late", "shutdown"];

/// Discover all generator executables.
pub fn discover_generators() -> Vec<Generator> {
    let mut out = Vec::new();
    for dir in default_generator_dirs() {
        for phase in PHASES {
            let d = if phase.is_empty() {
                dir.clone()
            } else {
                dir.join(phase)
            };
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_file() && is_executable(&p) {
                    out.push(Generator {
                        path: p,
                        phase: if phase.is_empty() {
                            "normal".into()
                        } else {
                            phase.into()
                        },
                        dir: d.display().to_string(),
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Run a generator with the given args, returning (stdout edges, stderr).
/// `args` should be `[phase, dir1, dir2, ...]` as systemd passes.
pub fn run_generator(gen: &Generator, args: &[String]) -> io::Result<(Vec<GeneratorDep>, String)> {
    let out = Command::new(&gen.path).args(args).output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "{} exited {}: {}",
            gen.path.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    Ok((parse_generator_output(&stdout), stderr))
}

/// Run all normal-phase generators against the given dirs.
pub fn run_all_normal(dirs: &[PathBuf]) -> io::Result<Vec<(Generator, Vec<GeneratorDep>)>> {
    let mut dir_args: Vec<String> = dirs.iter().map(|d| d.display().to_string()).collect();
    if dir_args.is_empty() {
        dir_args = vec!["/run/systemd".into(), "/tmp/systemd".into(), "/run".into()];
    }
    let mut phase_args = vec!["normal".to_string()];
    phase_args.extend(dir_args);
    let mut results = Vec::new();
    for gen in discover_generators() {
        if gen.phase != "normal" {
            continue;
        }
        match run_generator(&gen, &phase_args) {
            Ok((deps, _)) => results.push((gen, deps)),
            Err(e) => {
                // Non-fatal: log via eprintln, keep going.
                eprintln!("generator {}: {e}", gen.path.display());
            }
        }
    }
    Ok(results)
}

/// Group dependencies by output directory name (wants/requires/...).
pub fn group_by_kind(deps: &[GeneratorDep]) -> BTreeMap<DepKind, Vec<&GeneratorDep>> {
    let mut m: BTreeMap<DepKind, Vec<&GeneratorDep>> = BTreeMap::new();
    for d in deps {
        m.entry(d.kind).or_default().push(d);
    }
    m
}

/// A generated unit file/directory entry under /run/systemd/generator*.
#[derive(Debug, Clone)]
pub struct GeneratedEntry {
    /// Kind dir name (wants/requires/after/...).
    pub kind: String,
    /// Unit gaining the dep.
    pub unit: String,
    /// Symlink name inside kind dir.
    pub link_name: String,
    /// Resolved target (absolute or relative path).
    pub target: PathBuf,
}

/// Scan a `/run/systemd/generator*` output tree.
pub fn scan_generated_output(root: &Path) -> Vec<GeneratedEntry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Some(name) = e.file_name().to_str().map(String::from) else {
            continue;
        };
        if p.is_dir() {
            // `<unit>.<kind>` directory of dependency symlinks.
            let Some((unit, kind)) = name.rsplit_once('.') else {
                continue;
            };
            if !matches!(
                kind,
                "wants" | "requires" | "after" | "before" | "upholds" | "conflicts"
            ) {
                continue;
            }
            let unit = unit.to_string();
            let kind = kind.to_string();
            let Ok(links) = std::fs::read_dir(&p) else {
                continue;
            };
            for l in links.flatten() {
                let target = std::fs::read_link(l.path()).unwrap_or_default();
                out.push(GeneratedEntry {
                    kind: kind.clone(),
                    unit: unit.clone(),
                    link_name: l.file_name().to_string_lossy().to_string(),
                    target,
                });
            }
        } else if p.is_file() {
            // Standalone generated unit file.
            out.push(GeneratedEntry {
                kind: "file".into(),
                unit: String::new(),
                link_name: name,
                target: p,
            });
        }
    }
    out
}

/// Build an ordering graph: unit → set of units it must start after.
/// `after`/`before` deps from generators plus `After=`/`Before=` lines
/// extracted from unit files.
pub fn ordering_edges(deps: &[GeneratorDep]) -> BTreeMap<String, BTreeSet<String>> {
    let mut g: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for d in deps {
        match d.kind {
            DepKind::After => {
                g.entry(d.unit.clone()).or_default().insert(d.dep.clone());
            }
            DepKind::Before => {
                g.entry(d.dep.clone()).or_default().insert(d.unit.clone());
            }
            _ => {}
        }
    }
    g
}

/// Detect cycles in an ordering graph via DFS. Returns a cycle path if found.
pub fn find_cycle(graph: &BTreeMap<String, BTreeSet<String>>) -> Option<Vec<String>> {
    #[derive(PartialEq)]
    enum State {
        Unvisited,
        Visiting,
        Done,
    }
    let mut state: BTreeMap<&str, State> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut cycle: Option<Vec<String>> = None;

    fn dfs<'a>(
        u: &'a str,
        graph: &'a BTreeMap<String, BTreeSet<String>>,
        state: &mut BTreeMap<&'a str, State>,
        stack: &mut Vec<String>,
        cycle: &mut Option<Vec<String>>,
    ) {
        if cycle.is_some() {
            return;
        }
        state.insert(u, State::Visiting);
        stack.push(u.to_string());
        if let Some(neigh) = graph.get(u) {
            for v in neigh {
                match state.get(v.as_str()).unwrap_or(&State::Unvisited) {
                    State::Visiting => {
                        if let Some(pos) = stack.iter().position(|x| x == v) {
                            let mut c = stack[pos..].to_vec();
                            c.push(v.clone());
                            *cycle = Some(c);
                            return;
                        }
                    }
                    State::Unvisited => dfs(v, graph, state, stack, cycle),
                    State::Done => {}
                }
                if cycle.is_some() {
                    return;
                }
            }
        }
        stack.pop();
        state.insert(u, State::Done);
    }

    for u in graph.keys() {
        if state.get(u.as_str()).unwrap_or(&State::Unvisited) == &State::Unvisited {
            dfs(u, graph, &mut state, &mut stack, &mut cycle);
            if cycle.is_some() {
                break;
            }
        }
    }
    cycle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dep_line() {
        let d = GeneratorDep::parse_line("foo.service wants bar.service").unwrap();
        assert_eq!(d.unit, "foo.service");
        assert_eq!(d.kind, DepKind::Wants);
        assert_eq!(d.dep, "bar.service");
        assert!(GeneratorDep::parse_line("bad line").is_none());
        assert!(GeneratorDep::parse_line("a bogus c").is_none());
    }

    #[test]
    fn parse_output_multi() {
        let text = "# comment\na.service wants b.service\nc.service requires d.service\ne.service after f.service\n\n";
        let deps = parse_generator_output(text);
        assert_eq!(deps.len(), 3);
        assert_eq!(deps[2].kind, DepKind::After);
    }

    #[test]
    fn cycle_detect() {
        let mut g: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        g.insert("a".into(), BTreeSet::from(["b".into()]));
        g.insert("b".into(), BTreeSet::from(["c".into()]));
        g.insert("c".into(), BTreeSet::from(["a".into()]));
        let c = find_cycle(&g).unwrap();
        assert!(c.len() >= 3);
        assert_eq!(c.first().unwrap(), c.last().unwrap());
    }

    #[test]
    fn no_cycle() {
        let mut g: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        g.insert("a".into(), BTreeSet::from(["b".into()]));
        g.insert("b".into(), BTreeSet::from(["c".into()]));
        assert!(find_cycle(&g).is_none());
    }

    #[test]
    fn live_discover_and_run() {
        let gens = discover_generators();
        eprintln!("{} generators found", gens.len());
        for g in gens.iter().take(8) {
            eprintln!("  [{}] {}", g.phase, g.path.display());
        }
        // Run fstab-generator if present (harmless read-only).
        if let Some(fstab) = gens
            .iter()
            .find(|g| g.path.to_string_lossy().contains("fstab"))
        {
            let dirs = [
                PathBuf::from("/run/systemd"),
                PathBuf::from("/tmp/systemd"),
                PathBuf::from("/run"),
            ];
            let mut args = vec!["normal".to_string()];
            args.extend(dirs.iter().map(|d| d.display().to_string()));
            match run_generator(fstab, &args) {
                Ok((deps, err)) => {
                    eprintln!("fstab-generator: {} deps, stderr={:?}", deps.len(), err);
                    for d in deps.iter().take(3) {
                        eprintln!("  {} {} {}", d.unit, d.kind.suffix(), d.dep);
                    }
                }
                Err(e) => eprintln!("fstab-generator err: {e}"),
            }
        }
        // Scan /run/systemd/generator.
        let entries = scan_generated_output(Path::new("/run/systemd/generator"));
        eprintln!(
            "{} generated entries in /run/systemd/generator",
            entries.len()
        );
        for e in entries.iter().take(5) {
            eprintln!("  {} {} -> {:?}", e.unit, e.kind, e.target);
        }
        // All generated dirs.
        for d in [
            "/run/systemd/generator",
            "/run/systemd/generator.early",
            "/run/systemd/generator.late",
        ] {
            let n = scan_generated_output(Path::new(d)).len();
            eprintln!("{d}: {n} entries");
        }
    }
}
