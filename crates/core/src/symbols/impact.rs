//! What a commit changed at the function level, and which code calls the changed functions.
//!
//! Callers come from the name-based index, so calls on receivers of unknown type are
//! reported as uncertain rather than dropped.

use std::collections::HashSet;

use anyhow::Result;

use super::index::{Located, SymbolIndex};
use super::parse::{FileSymbols, Symbol, SymbolKind, is_php_path};
use crate::git::{FileChange, Repo};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolChange {
    Added,
    Removed,
    /// The declaration line changed (name, parameters, return type, visibility).
    SignatureChanged,
    /// Only the body changed.
    BodyChanged,
}

/// A place that calls a changed function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub path: String,
    /// 0-based line, in the commit (also for removed functions: their callers are in untouched files).
    pub line: u32,
    /// The calling line, trimmed.
    pub context: String,
    /// Fully qualified name of the function or method the call is in, if any.
    pub within: Option<String>,
    /// False when matched by name only (`$x->save()` with `$x` of unknown type).
    pub certain: bool,
    /// The commit changed the caller's file.
    pub touched: bool,
}

/// A function or method the commit changed, with its callers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedSymbol {
    /// Path in the commit, or in the parent for removed functions.
    pub path: String,
    /// The declaration in the commit, or in the parent for removed functions.
    pub symbol: Symbol,
    pub change: SymbolChange,
    /// For removed functions, only callers in files the commit did not touch: they still call it.
    pub callers: Vec<Caller>,
}

/// Both versions of one changed file. Paths are `None` for the missing side of an addition or deletion.
pub struct FileVersions<'a> {
    pub old_path: Option<&'a str>,
    pub new_path: Option<&'a str>,
    pub old_text: &'a str,
    pub new_text: &'a str,
}

/// Read the changed PHP files of a commit and analyse them; `old` is `None` for a root commit.
pub fn analyse_commit(repo: &Repo, changes: &[FileChange], old: Option<&SymbolIndex>, new: &SymbolIndex) -> Result<Vec<ChangedSymbol>> {
    let read = |side: &Option<crate::git::FileSide>| -> Result<String> {
        match side {
            Some(s) => Ok(String::from_utf8_lossy(&repo.read_blob(s.id)?).into_owned()),
            None => Ok(String::new()),
        }
    };
    let mut texts = Vec::new();
    for c in changes.iter().filter(|c| is_php_path(c.path()) && !c.is_submodule()) {
        texts.push((c, read(&c.old)?, read(&c.new)?));
    }
    let files: Vec<FileVersions<'_>> = texts
        .iter()
        .map(|(c, old_text, new_text)| FileVersions {
            old_path: c.old.as_ref().map(|s| s.path.as_str()),
            new_path: c.new.as_ref().map(|s| s.path.as_str()),
            old_text,
            new_text,
        })
        .collect();
    Ok(analyse(old, new, &files))
}

/// Changed functions and methods across `files`, each with its callers.
pub fn analyse(old: Option<&SymbolIndex>, new: &SymbolIndex, files: &[FileVersions<'_>]) -> Vec<ChangedSymbol> {
    let touched: HashSet<&str> = files.iter().flat_map(|f| [f.old_path, f.new_path]).flatten().collect();
    let mut out = Vec::new();
    for f in files {
        let old_syms = f.old_path.and_then(|p| old.and_then(|o| o.file(p)));
        let new_syms = f.new_path.and_then(|p| new.file(p));
        out.extend(compare_file(f, old_syms, new_syms));
    }
    for changed in &mut out {
        changed.callers = match (changed.change, old) {
            (SymbolChange::Removed, Some(old)) => callers(old, changed, &touched).into_iter().filter(|c| !c.touched).collect(),
            (SymbolChange::Removed, None) => Vec::new(),
            _ => callers(new, changed, &touched),
        };
    }
    out
}

fn is_callable(s: &Symbol) -> bool {
    matches!(s.kind, SymbolKind::Function | SymbolKind::Method)
}

/// Functions and methods that differ between the two versions of one file (callers not filled in).
fn compare_file(f: &FileVersions<'_>, old: Option<&FileSymbols>, new: Option<&FileSymbols>) -> Vec<ChangedSymbol> {
    let old_lines: Vec<&str> = f.old_text.split('\n').collect();
    let new_lines: Vec<&str> = f.new_text.split('\n').collect();
    let old_syms: Vec<&Symbol> = old.map_or(Vec::new(), |o| o.symbols.iter().filter(|s| is_callable(s)).collect());
    let new_syms: Vec<&Symbol> = new.map_or(Vec::new(), |n| n.symbols.iter().filter(|s| is_callable(s)).collect());
    let changed = |path: &str, symbol: &Symbol, change| ChangedSymbol { path: path.to_string(), symbol: symbol.clone(), change, callers: Vec::new() };
    let mut out = Vec::new();
    for n in &new_syms {
        let Some(path) = f.new_path else { continue };
        let change = match old_syms.iter().find(|o| o.fqn.eq_ignore_ascii_case(&n.fqn)) {
            None => Some(SymbolChange::Added),
            Some(o) if normalised(&o.signature) != normalised(&n.signature) => Some(SymbolChange::SignatureChanged),
            Some(o) if body(&old_lines, o) != body(&new_lines, n) => Some(SymbolChange::BodyChanged),
            Some(_) => None,
        };
        out.extend(change.map(|c| changed(path, n, c)));
    }
    for o in old_syms.iter().filter(|o| !new_syms.iter().any(|n| n.fqn.eq_ignore_ascii_case(&o.fqn))) {
        out.extend(f.old_path.map(|path| changed(path, o, SymbolChange::Removed)));
    }
    out
}

fn normalised(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The declaration's lines with indentation and blank lines ignored.
fn body(lines: &[&str], s: &Symbol) -> Vec<String> {
    let end = (s.last_line as usize + 1).min(lines.len());
    let start = (s.first_line as usize).min(end);
    lines[start..end].iter().map(|l| normalised(l)).filter(|l| !l.is_empty()).collect()
}

/// Calls to `changed` found in `index`, each with the function it sits in.
fn callers(index: &SymbolIndex, changed: &ChangedSymbol, touched: &HashSet<&str>) -> Vec<Caller> {
    let target = Located { path: changed.path.clone(), symbol: changed.symbol.clone() };
    index
        .references(&target)
        .into_iter()
        .map(|hit| {
            let line = hit.reference.span.line;
            let within = index.file(&hit.path).and_then(|f| enclosing(f, line)).map(|s| s.fqn.clone());
            let touched = touched.contains(hit.path.as_str());
            Caller { path: hit.path, line, context: hit.reference.context, within, certain: hit.certain, touched }
        })
        .collect()
}

/// The innermost function or method whose declaration spans `line`.
fn enclosing(file: &FileSymbols, line: u32) -> Option<&Symbol> {
    file.symbols
        .iter()
        .filter(|s| is_callable(s) && s.first_line <= line && line <= s.last_line)
        .min_by_key(|s| s.last_line - s.first_line)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::symbols::parse::parse_php;

    fn index(files: &[(&str, &str)]) -> SymbolIndex {
        let parsed = files.iter().map(|(p, src)| (p.to_string(), Arc::new(parse_php(src)))).collect();
        SymbolIndex::from_files(gix::ObjectId::null(gix::hash::Kind::Sha1), parsed)
    }

    fn modified<'a>(path: &'a str, old_text: &'a str, new_text: &'a str) -> FileVersions<'a> {
        FileVersions { old_path: Some(path), new_path: Some(path), old_text, new_text }
    }

    const SERVICE_OLD: &str = "<?php\nnamespace App;\nclass Service {\n    public function send(int $id): void {\n        log($id);\n    }\n    public function same(): void {}\n    public function gone(): void {}\n    public function tweak(): void {\n        $a = 1;\n    }\n}\n";
    const SERVICE_NEW: &str = "<?php\nnamespace App;\nclass Service {\n    public function send(int $id, bool $now): void {\n        log($id);\n    }\n    public function same(): void {}\n    public function tweak(): void {\n        $a = 2;\n    }\n    public function fresh(): void {}\n}\n";
    const JOB: &str = "<?php\nnamespace App;\nclass Job {\n    public function handle(Service $s) {\n        Service::send(1);\n        Service::gone();\n    }\n}\n";
    const CTRL_OLD: &str = "<?php\nnamespace App;\nclass Ctrl {\n    public function store() {\n        Service::send(1);\n    }\n}\n";
    const CTRL_NEW: &str = "<?php\nnamespace App;\nclass Ctrl {\n    public function store() {\n        Service::send(1, true);\n        Service::fresh();\n    }\n}\n";

    fn run() -> Vec<ChangedSymbol> {
        let old = index(&[("app/Service.php", SERVICE_OLD), ("app/Job.php", JOB), ("app/Ctrl.php", CTRL_OLD)]);
        let new = index(&[("app/Service.php", SERVICE_NEW), ("app/Job.php", JOB), ("app/Ctrl.php", CTRL_NEW)]);
        let files = [modified("app/Service.php", SERVICE_OLD, SERVICE_NEW), modified("app/Ctrl.php", CTRL_OLD, CTRL_NEW)];
        analyse(Some(&old), &new, &files)
    }

    fn find<'a>(all: &'a [ChangedSymbol], fqn: &str) -> &'a ChangedSymbol {
        all.iter().find(|c| c.symbol.fqn == fqn).unwrap_or_else(|| panic!("{fqn} not reported: {all:#?}"))
    }

    #[test]
    fn classifies_changes() {
        let all = run();
        assert_eq!(find(&all, "App\\Service::send").change, SymbolChange::SignatureChanged);
        assert_eq!(find(&all, "App\\Service::tweak").change, SymbolChange::BodyChanged);
        assert_eq!(find(&all, "App\\Service::fresh").change, SymbolChange::Added);
        assert_eq!(find(&all, "App\\Service::gone").change, SymbolChange::Removed);
        assert_eq!(find(&all, "App\\Ctrl::store").change, SymbolChange::BodyChanged);
        assert!(all.iter().all(|c| c.symbol.fqn != "App\\Service::same"));
    }

    #[test]
    fn splits_callers_by_touched_files() {
        let all = run();
        let send = find(&all, "App\\Service::send");
        let untouched: Vec<_> = send.callers.iter().filter(|c| !c.touched).collect();
        assert_eq!(untouched.len(), 1, "{:#?}", send.callers);
        assert_eq!(untouched[0].path, "app/Job.php");
        assert_eq!(untouched[0].within.as_deref(), Some("App\\Job::handle"));
        assert!(untouched[0].certain);
        let updated = send.callers.iter().find(|c| c.touched).expect("the controller was updated");
        assert_eq!(updated.within.as_deref(), Some("App\\Ctrl::store"));
    }

    #[test]
    fn removed_function_still_called_from_untouched_file() {
        let all = run();
        let gone = find(&all, "App\\Service::gone");
        assert_eq!(gone.callers.len(), 1);
        assert_eq!((gone.callers[0].path.as_str(), gone.callers[0].touched), ("app/Job.php", false));
    }
}
