//! A class's neighbourhood in one version: what it inherits from, what extends it, and which
//! files use it.

use std::collections::BTreeMap;

use super::index::{Located, SymbolIndex};

/// A class, interface, trait or enum named as a supertype; `location` is `None` when it is not
/// in the index (framework or vendor code).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ancestor {
    pub fqn: String,
    pub location: Option<Located>,
    /// 1 for direct supertypes, 2 for theirs, and so on.
    pub depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassNeighbourhood {
    pub class: Located,
    /// Nearest first.
    pub ancestors: Vec<Ancestor>,
    /// Classes that name this one as a direct supertype.
    pub children: Vec<Located>,
    /// Files that refer to the class (outside its own file), with how many references each.
    pub users: Vec<(String, usize)>,
}

/// Stop following supertypes this many levels up.
const MAX_ANCESTOR_DEPTH: u32 = 6;

/// The class at a position: the class-like symbol or reference under it, else the innermost
/// class whose declaration spans the line.
pub fn class_at(index: &SymbolIndex, path: &str, line: u32, col: u32) -> Option<Located> {
    if let Some(lookup) = index.definition_at(path, line, col)
        && let Some(class) = lookup.candidates.into_iter().find(|c| c.symbol.kind.is_class_like())
    {
        return Some(class);
    }
    let file = index.file(path)?;
    let symbol = file
        .symbols
        .iter()
        .filter(|s| s.kind.is_class_like() && s.first_line <= line && line <= s.last_line)
        .min_by_key(|s| s.last_line - s.first_line)?;
    Some(Located { path: path.to_string(), symbol: symbol.clone() })
}

/// The neighbourhood of `class` in `index`.
pub fn neighbourhood(index: &SymbolIndex, class: Located) -> ClassNeighbourhood {
    let classes: Vec<Located> = index
        .files()
        .flat_map(|(path, f)| f.symbols.iter().filter(|s| s.kind.is_class_like()).map(|s| Located { path: path.clone(), symbol: s.clone() }))
        .collect();
    let find = |fqn: &str| classes.iter().find(|c| c.symbol.fqn.eq_ignore_ascii_case(fqn)).cloned();

    let mut ancestors: Vec<Ancestor> = Vec::new();
    let mut frontier = vec![(class.symbol.supertypes.clone(), 1)];
    while let Some((names, depth)) = frontier.pop() {
        for fqn in names {
            if depth > MAX_ANCESTOR_DEPTH || ancestors.iter().any(|a| a.fqn.eq_ignore_ascii_case(&fqn)) {
                continue;
            }
            let location = find(&fqn);
            if let Some(l) = &location {
                frontier.insert(0, (l.symbol.supertypes.clone(), depth + 1));
            }
            ancestors.push(Ancestor { fqn, location, depth });
        }
    }
    ancestors.sort_by_key(|a| a.depth);

    let mut children: Vec<Located> =
        classes.iter().filter(|c| c.symbol.supertypes.iter().any(|s| s.eq_ignore_ascii_case(&class.symbol.fqn))).cloned().collect();
    children.sort_by(|a, b| a.symbol.fqn.cmp(&b.symbol.fqn));

    let mut users: BTreeMap<String, usize> = BTreeMap::new();
    for hit in index.references(&class) {
        if hit.path != class.path {
            *users.entry(hit.path).or_default() += 1;
        }
    }
    ClassNeighbourhood { class, ancestors, children, users: users.into_iter().collect() }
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

    const BASE: &str = "<?php\nnamespace App;\nabstract class Model implements \\JsonSerializable {}\n";
    const INVOICE: &str = "<?php\nnamespace App;\nclass Invoice extends Model {\n    use HasTotals;\n    public function total() {}\n}\n";
    const TRAIT: &str = "<?php\nnamespace App;\ntrait HasTotals {}\n";
    const CREDIT: &str = "<?php\nnamespace App;\nclass CreditNote extends Invoice {}\n";
    const CTRL: &str = "<?php\nnamespace App\\Http;\nuse App\\Invoice;\nclass Ctrl {\n    public function show(Invoice $i) {\n        return new Invoice();\n    }\n}\n";

    fn idx() -> SymbolIndex {
        index(&[("app/Model.php", BASE), ("app/Invoice.php", INVOICE), ("app/HasTotals.php", TRAIT), ("app/CreditNote.php", CREDIT), ("app/Http/Ctrl.php", CTRL)])
    }

    #[test]
    fn finds_the_class_at_a_position() {
        let idx = idx();
        // Inside a method: the enclosing class.
        assert_eq!(class_at(&idx, "app/Invoice.php", 4, 4).unwrap().symbol.fqn, "App\\Invoice");
        // On a class name used in another file: that class.
        let line = CTRL.lines().position(|l| l.contains("new Invoice")).unwrap() as u32;
        let col = CTRL.lines().nth(line as usize).unwrap().find("Invoice").unwrap() as u32 + 1;
        assert_eq!(class_at(&idx, "app/Http/Ctrl.php", line, col).unwrap().symbol.fqn, "App\\Invoice");
    }

    #[test]
    fn collects_ancestors_children_and_users() {
        let idx = idx();
        let invoice = class_at(&idx, "app/Invoice.php", 4, 4).unwrap();
        let n = neighbourhood(&idx, invoice);
        let ancestors: Vec<(&str, u32, bool)> = n.ancestors.iter().map(|a| (a.fqn.as_str(), a.depth, a.location.is_some())).collect();
        assert_eq!(ancestors, vec![("App\\Model", 1, true), ("App\\HasTotals", 1, true), ("JsonSerializable", 2, false)]);
        assert_eq!(n.children.iter().map(|c| c.symbol.fqn.as_str()).collect::<Vec<_>>(), vec!["App\\CreditNote"]);
        assert_eq!(n.users, vec![("app/CreditNote.php".to_string(), 1), ("app/Http/Ctrl.php".to_string(), 3)]);
    }
}
