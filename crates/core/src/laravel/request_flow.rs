//! Follow a request: from a route's controller method through the calls it makes, a few
//! levels deep, resolved with the symbol index of one commit.

use std::collections::HashSet;

use crate::symbols::parse::RefKind;
use crate::symbols::{Symbol, SymbolIndex, SymbolKind};

/// One function or method on the request's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowStep {
    pub path: String,
    pub symbol: Symbol,
    /// 0 for the controller method.
    pub depth: u32,
    /// The step that calls this one; `None` for the controller method.
    pub caller: Option<usize>,
    /// False when matched by name only or when the call could reach more than one definition.
    pub certain: bool,
}

/// How many calls deep to follow.
pub const MAX_DEPTH: u32 = 3;
/// A path longer than this is not readable as a diagram.
pub const MAX_STEPS: usize = 30;
/// Calls that could reach more definitions than this (`$model->save()`) are too vague to follow.
const MAX_CANDIDATES: usize = 3;

/// The calls reachable from `class::method`, breadth first; empty when the method is not in `index`.
/// Each function appears once, under the first step that calls it.
pub fn follow(index: &SymbolIndex, class: &str, method: &str) -> Vec<FlowStep> {
    let fqn = format!("{class}::{method}");
    let start = index.files().find_map(|(path, f)| {
        let s = f.symbols.iter().find(|s| s.kind == SymbolKind::Method && s.fqn.eq_ignore_ascii_case(&fqn))?;
        Some((path.clone(), s.clone()))
    });
    let Some((path, symbol)) = start else { return Vec::new() };
    let mut seen: HashSet<String> = HashSet::from([symbol.fqn.to_ascii_lowercase()]);
    let mut steps = vec![FlowStep { path, symbol, depth: 0, caller: None, certain: true }];
    let mut next = 0;
    while next < steps.len() && steps.len() < MAX_STEPS {
        if steps[next].depth < MAX_DEPTH {
            for (path, symbol, certain) in calls_in(index, &steps[next]) {
                if steps.len() >= MAX_STEPS {
                    break;
                }
                if seen.insert(symbol.fqn.to_ascii_lowercase()) {
                    let depth = steps[next].depth + 1;
                    steps.push(FlowStep { path, symbol, depth, caller: Some(next), certain });
                }
            }
        }
        next += 1;
    }
    steps
}

/// Functions and methods called from inside `step`'s declaration, in source order.
fn calls_in(index: &SymbolIndex, step: &FlowStep) -> Vec<(String, Symbol, bool)> {
    let Some(file) = index.file(&step.path) else { return Vec::new() };
    let lines = step.symbol.first_line..=step.symbol.last_line;
    let mut out = Vec::new();
    for r in file.refs.iter().filter(|r| lines.contains(&r.span.line)) {
        let known_receiver = match &r.kind {
            RefKind::Method { class } => class.is_some(),
            RefKind::Function { .. } => true,
            _ => continue,
        };
        let Some(lookup) = index.definition_at(&step.path, r.span.line, r.span.start) else { continue };
        let callable: Vec<_> =
            lookup.candidates.into_iter().filter(|c| matches!(c.symbol.kind, SymbolKind::Method | SymbolKind::Function)).collect();
        if callable.is_empty() || callable.len() > MAX_CANDIDATES {
            continue;
        }
        let certain = known_receiver && callable.len() == 1;
        out.extend(callable.into_iter().map(|c| (c.path, c.symbol, certain)));
    }
    out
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

    const CTRL: &str = "<?php\nnamespace App\\Http\\Controllers;\nuse App\\Services\\Billing;\nclass InvoiceController {\n    public function send(int $id) {\n        Billing::deliver($id);\n        $this->audit();\n        $x->save();\n    }\n    private function audit() {}\n}\n";
    const BILLING: &str = "<?php\nnamespace App\\Services;\nclass Billing {\n    public static function deliver(int $id) {\n        self::render($id);\n    }\n    public static function render(int $id) {\n        self::deliver($id);\n    }\n}\n";
    const MODELS: &str = "<?php\nnamespace App\\Models;\nclass A { public function save() {} }\nclass B { public function save() {} }\nclass C { public function save() {} }\nclass D { public function save() {} }\n";

    fn names(steps: &[FlowStep]) -> Vec<(&str, u32)> {
        steps.iter().map(|s| (s.symbol.fqn.as_str(), s.depth)).collect()
    }

    #[test]
    fn follows_calls_breadth_first_once_each() {
        let idx = index(&[("app/Http/Controllers/InvoiceController.php", CTRL), ("app/Services/Billing.php", BILLING), ("app/Models/All.php", MODELS)]);
        let steps = follow(&idx, "App\\Http\\Controllers\\InvoiceController", "send");
        assert_eq!(
            names(&steps),
            vec![
                ("App\\Http\\Controllers\\InvoiceController::send", 0),
                ("App\\Services\\Billing::deliver", 1),
                ("App\\Http\\Controllers\\InvoiceController::audit", 1),
                ("App\\Services\\Billing::render", 2),
            ],
            "the recursive call back to deliver() and the vague $x->save() are not followed"
        );
        assert_eq!(steps[3].caller, Some(1));
        assert!(steps.iter().all(|s| s.certain));
    }

    #[test]
    fn unknown_method_gives_nothing() {
        let idx = index(&[("app/Http/Controllers/InvoiceController.php", CTRL)]);
        assert!(follow(&idx, "App\\Http\\Controllers\\InvoiceController", "missing").is_empty());
    }
}
