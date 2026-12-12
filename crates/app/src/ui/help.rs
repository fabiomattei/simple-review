//! Keyboard shortcut reference.

pub const SHORTCUTS: &[(&str, &str)] = &[
    ("n  /  F7", "Next change (continues into the next file)"),
    ("p  /  Shift+F7  /  Shift+N", "Previous change"),
    ("]  /  Alt+↓", "Next file"),
    ("[  /  Alt+↑", "Previous file"),
    ("j  /  k", "Next / previous commit"),
    ("Alt+←  /  Alt+→", "Back / forward in navigation history"),
    ("↑ ↓  PgUp PgDn  Home End", "Scroll the diff"),
    ("← →", "Scroll the diff horizontally"),
    ("Cmd/Ctrl+click  /  F12", "Go to definition (in the version of the pane clicked)"),
    ("Shift+F12", "Find references"),
    ("o", "Open the definition shown in the peek panel"),
    ("Esc", "Close the peek panel"),
    ("b", "Toggle the blame gutter (* committer ≠ author, ^ AI-assisted)"),
    ("Shift+B", "Blame by author / by committer"),
    ("t", "Changed files / all files at the commit"),
    ("g", "Changed files in reading order (entry points first) / by path"),
    ("d", "Map: the commit as a diagram (click a file to open it)"),
    ("drag  /  Shift+click", "Select lines (drag across text or line numbers)"),
    ("c", "Comment on the selected lines (or the cursor line)"),
    (".  /  ,", "Next / previous comment thread in this file"),
    ("Cmd/Ctrl+Enter", "Save a comment"),
    ("q", "Quality: secrets, new warnings, complexity, coverage"),
    ("v", "Toggle the coverage overlay"),
    ("h", "History of the selected lines / function at the cursor"),
    ("l", "Laravel: schema, packages and routes for this commit"),
    ("u", "Toggle split / unified view"),
    ("w", "Toggle ignore whitespace"),
    ("i", "Toggle word (intra-line) highlighting"),
    ("r", "Toggle reviewed for the current file"),
    ("m", "Cycle merge parent"),
    ("a", "Show only AI-assisted commits"),
    ("Enter", "Show a collapsed or large file"),
    ("Cmd/Ctrl+O  /  Cmd/Ctrl+T", "Open a repository (in a new tab)"),
    ("Cmd/Ctrl+W", "Close tab"),
    ("Ctrl+Tab  /  Ctrl+Shift+Tab", "Next / previous tab"),
    ("Cmd/Ctrl+D", "Bookmark the cursor line"),
    ("Cmd/Ctrl+Shift+D", "Show bookmarks"),
    ("Cmd/Ctrl +  /  −", "Zoom in / out"),
    ("Cmd/Ctrl+,", "Preferences"),
    ("F5", "Reload commits"),
    ("?  /  F1", "Show this help"),
];

pub fn show(ctx: &egui::Context, open: &mut bool) {
    egui::Window::new("Keyboard shortcuts")
        .open(open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Grid::new("shortcuts").striped(true).num_columns(2).show(ui, |ui| {
                for (keys, what) in SHORTCUTS {
                    ui.monospace(*keys);
                    ui.label(*what);
                    ui.end_row();
                }
            });
        });
}
