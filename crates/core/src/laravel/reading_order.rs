//! A suggested order for reading a Laravel commit: where the change starts, then what it calls.

use super::risk::{Risk, risk_of};
use crate::git::FileChange;

/// Groups in reading order: entry points first, generated files last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReadingGroup {
    EntryPoints,
    Logic,
    Data,
    Views,
    Tests,
    Config,
    Other,
    Generated,
}

impl ReadingGroup {
    pub fn label(self) -> &'static str {
        match self {
            ReadingGroup::EntryPoints => "Entry points",
            ReadingGroup::Logic => "Logic",
            ReadingGroup::Data => "Data",
            ReadingGroup::Views => "Views & frontend",
            ReadingGroup::Tests => "Tests",
            ReadingGroup::Config => "Config & dependencies",
            ReadingGroup::Other => "Other",
            ReadingGroup::Generated => "Generated & ignored",
        }
    }
}

/// Where requests, commands and events come in.
const ENTRY_PREFIXES: [&str; 6] = ["routes/", "app/Http/", "app/Console/", "app/Jobs/", "app/Listeners/", "app/Livewire/"];

/// The reading group of `path`; `collapsed` marks generated or ignored paths, decided by the caller.
pub fn group_of(path: &str, collapsed: bool) -> ReadingGroup {
    if collapsed {
        return ReadingGroup::Generated;
    }
    match risk_of(path) {
        Some(Risk::Routes) => return ReadingGroup::EntryPoints,
        Some(Risk::Migration) => return ReadingGroup::Data,
        Some(Risk::Config | Risk::EnvExample | Risk::Dependencies) => return ReadingGroup::Config,
        None => {}
    }
    if ENTRY_PREFIXES.iter().any(|p| path.starts_with(p)) {
        ReadingGroup::EntryPoints
    } else if path.starts_with("app/Models/") || path.starts_with("database/") {
        ReadingGroup::Data
    } else if path.starts_with("app/") || path.starts_with("src/") {
        ReadingGroup::Logic
    } else if path.starts_with("resources/") {
        ReadingGroup::Views
    } else if path.starts_with("tests/") {
        ReadingGroup::Tests
    } else if path.starts_with("bootstrap/") {
        ReadingGroup::Config
    } else {
        ReadingGroup::Other
    }
}

/// Sort `files` by reading group, then by path.
pub fn sort_for_reading(files: &mut [FileChange], collapsed: impl Fn(&str) -> bool) {
    files.sort_by_cached_key(|f| (group_of(f.path(), collapsed(f.path())), f.path().to_string()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{ChangeStatus, EntryType, FileSide};

    fn change(path: &str) -> FileChange {
        let side = FileSide { path: path.into(), id: gix::ObjectId::null(gix::hash::Kind::Sha1), entry: EntryType::File };
        FileChange { status: ChangeStatus::Modified, old: Some(side.clone()), new: Some(side) }
    }

    #[test]
    fn groups_laravel_paths() {
        assert_eq!(group_of("routes/web.php", false), ReadingGroup::EntryPoints);
        assert_eq!(group_of("app/Http/Controllers/InvoiceController.php", false), ReadingGroup::EntryPoints);
        assert_eq!(group_of("app/Services/InvoiceService.php", false), ReadingGroup::Logic);
        assert_eq!(group_of("app/Models/Invoice.php", false), ReadingGroup::Data);
        assert_eq!(group_of("database/migrations/2024_01_01_create_invoices.php", false), ReadingGroup::Data);
        assert_eq!(group_of("resources/views/invoice.blade.php", false), ReadingGroup::Views);
        assert_eq!(group_of("tests/Feature/InvoiceTest.php", false), ReadingGroup::Tests);
        assert_eq!(group_of("config/app.php", false), ReadingGroup::Config);
        assert_eq!(group_of("composer.json", false), ReadingGroup::Config);
        assert_eq!(group_of("README.md", false), ReadingGroup::Other);
        assert_eq!(group_of("app/Services/InvoiceService.php", true), ReadingGroup::Generated);
    }

    #[test]
    fn sorts_by_group_then_path() {
        let mut files: Vec<FileChange> = [
            "tests/Feature/InvoiceTest.php",
            "composer.lock",
            "app/Services/InvoiceService.php",
            "app/Models/Invoice.php",
            "app/Http/Controllers/InvoiceController.php",
            "app/Actions/SendInvoice.php",
            "routes/web.php",
        ]
        .into_iter()
        .map(change)
        .collect();
        sort_for_reading(&mut files, |p| p == "composer.lock");
        let order: Vec<&str> = files.iter().map(FileChange::path).collect();
        assert_eq!(
            order,
            [
                "app/Http/Controllers/InvoiceController.php",
                "routes/web.php",
                "app/Actions/SendInvoice.php",
                "app/Services/InvoiceService.php",
                "app/Models/Invoice.php",
                "tests/Feature/InvoiceTest.php",
                "composer.lock",
            ]
        );
    }
}
