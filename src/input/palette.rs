//! The command palette (task 046): every built-in `:`-command and key binding
//! in one searchable list, opened with `F1` (or by typing `:help`).
//!
//! The owner asked for this directly: "we need a shortcut (and a note about it
//! in the UI) that shows an overlay window with all commands, like `:explain`,
//! `:export`, etc. This is VERY important." Discoverability was the one thing
//! the inline `:`-commands could not offer — a user had to already know a
//! command to find it.
//!
//! The module is pure (no I/O, no terminal): the app owns the key handling and
//! the rendering, and its logic is testable on its own.

/// One palette row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// The key or typed command that triggers it.
    pub keys: &'static str,
    /// What it does (shown dim, searched).
    pub help: &'static str,
    /// The exact line to run, for the typed commands (`None` for a key
    /// binding — those are pressed, not run).
    pub command: Option<&'static str>,
}

/// The palette's rows, in display order: the typed commands first (they can be
/// run from the palette), then the key bindings.
pub const ENTRIES: &[Entry] = &[
    Entry {
        keys: ":settings",
        help: "open the settings panel",
        command: Some(":settings"),
    },
    Entry {
        keys: ":new",
        help: "start a fresh conversation",
        command: Some(":new"),
    },
    Entry {
        keys: ":compress",
        help: "summarise the conversation and replace the context",
        command: Some(":compress"),
    },
    Entry {
        keys: ":resume",
        help: "restore a saved conversation",
        command: Some(":resume"),
    },
    Entry {
        keys: ":undo",
        help: "undo list: preview and restore",
        command: Some(":undo"),
    },
    Entry {
        keys: ":explain",
        help: "explain the last output",
        command: Some(":explain"),
    },
    Entry {
        keys: ":export",
        help: "write the transcript as Markdown",
        command: Some(":export"),
    },
    Entry {
        keys: ":export clip",
        help: "copy the transcript to the clipboard",
        command: Some(":export clip"),
    },
    Entry {
        keys: ":ro",
        help: "toggle read-only mode",
        command: Some(":ro"),
    },
    Entry {
        keys: ":afk",
        help: "toggle AFK mode",
        command: Some(":afk"),
    },
    Entry {
        keys: ":trust",
        help: "list the session's trust rules",
        command: Some(":trust"),
    },
    Entry {
        keys: ":memory",
        help: "list the phrase → command memory",
        command: Some(":memory"),
    },
    Entry {
        keys: ":notes",
        help: "list the AI notes (:notes rm <id> to remove one)",
        command: Some(":notes"),
    },
    Entry {
        keys: ":note",
        help: "save a note by hand: :note <text>",
        command: Some(":note"),
    },
    Entry {
        keys: ":journal",
        help: "journal and snapshot stats",
        command: Some(":journal"),
    },
    Entry {
        keys: ":skills",
        help: "list the skill recipes",
        command: Some(":skills"),
    },
    Entry {
        keys: ":help",
        help: "this list",
        command: Some(":help"),
    },
    Entry {
        keys: "F1",
        help: "this list",
        command: None,
    },
    Entry {
        keys: "Ctrl+Space",
        help: "toggle AI mode",
        command: None,
    },
    Entry {
        keys: "Ctrl+K",
        help: "compact the conversation (steering prompt)",
        command: None,
    },
    Entry {
        keys: "Ctrl+R",
        help: "fuzzy history picker",
        command: None,
    },
    Entry {
        keys: "Ctrl+X",
        help: "explain the last output",
        command: None,
    },
    Entry {
        keys: "Ctrl+Alt+B",
        help: "side panel: ask about a full-screen app's screen",
        command: None,
    },
    Entry {
        keys: "Alt+S / Alt+A / Alt+R",
        help: "settings / AI / read-only",
        command: None,
    },
    Entry {
        keys: "Ctrl+Q",
        help: "quit Basher",
        command: None,
    },
];

/// The open palette: the typed query, the matching entries, the selection.
#[derive(Debug, Clone, Default)]
pub struct Palette {
    query: String,
    matches: Vec<usize>,
    selected: usize,
}

impl Palette {
    /// A fresh palette showing every entry.
    #[must_use]
    pub fn new() -> Self {
        let mut palette = Self::default();
        palette.refilter();
        palette
    }

    /// The typed filter text.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The matching entries, in display order.
    #[must_use]
    pub fn matches(&self) -> &[usize] {
        &self.matches
    }

    /// The selected row's entry, if any.
    #[must_use]
    pub fn selected(&self) -> Option<&'static Entry> {
        self.matches
            .get(self.selected)
            .and_then(|index| ENTRIES.get(*index))
    }

    /// How many matching rows there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.matches.len()
    }

    /// Whether nothing matches the query.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }

    /// Move the selection by `delta` rows (clamped, no wrap).
    pub fn move_by(&mut self, delta: isize) {
        if self.matches.is_empty() {
            self.selected = 0;
            return;
        }
        let last = self.matches.len() - 1;
        self.selected = (self.selected as isize + delta).clamp(0, last as isize) as usize;
    }

    /// Add a character to the query and re-filter.
    pub fn insert(&mut self, c: char) {
        self.query.push(c);
        self.refilter();
    }

    /// Remove the query's last character and re-filter.
    pub fn backspace(&mut self) {
        self.query.pop();
        self.refilter();
    }

    /// Re-filter by the query: a subsequence match over the command name
    /// (so `cpr` finds `:compress`) or a plain substring match over the help
    /// text (so `clipboard` finds `:export clip`). Deliberately not a
    /// subsequence over the help text: that matches almost everything.
    fn refilter(&mut self) {
        let needle: Vec<char> = self.query.to_lowercase().chars().collect();
        let query = self.query.to_lowercase();
        self.matches = ENTRIES
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                needle.is_empty()
                    || is_subsequence(&needle, &entry.keys.to_lowercase())
                    || entry.help.to_lowercase().contains(&query)
            })
            .map(|(index, _)| index)
            .collect();
        self.selected = self.selected.min(self.matches.len().saturating_sub(1));
    }
}

/// Whether `needle`'s characters appear in `haystack` in order.
fn is_subsequence(needle: &[char], haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle.iter().all(|want| chars.any(|have| have == *want))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_palette_lists_everything() {
        let palette = Palette::new();
        assert_eq!(palette.len(), ENTRIES.len());
        assert_eq!(palette.selected().map(|e| e.keys), Some(":settings"));
    }

    #[test]
    fn typing_filters_and_resets_the_selection() {
        let mut palette = Palette::new();
        palette.move_by(3);
        for c in "compress".chars() {
            palette.insert(c);
        }
        assert_eq!(palette.len(), 1);
        assert_eq!(palette.selected().map(|e| e.keys), Some(":compress"));
    }

    #[test]
    fn the_help_text_is_searchable_too() {
        let mut palette = Palette::new();
        for c in "clipboard".chars() {
            palette.insert(c);
        }
        assert_eq!(palette.selected().map(|e| e.keys), Some(":export clip"));
    }

    #[test]
    fn a_subsequence_finds_an_entry() {
        let mut palette = Palette::new();
        for c in "cpr".chars() {
            palette.insert(c);
        }
        assert_eq!(palette.selected().map(|e| e.keys), Some(":compress"));
    }

    #[test]
    fn backspace_widens_the_match_again() {
        let mut palette = Palette::new();
        for c in "zzz".chars() {
            palette.insert(c);
        }
        assert!(palette.is_empty());
        // Moving with no matches is safe.
        palette.move_by(1);
        assert_eq!(palette.selected(), None);
        for _ in 0..3 {
            palette.backspace();
        }
        assert_eq!(palette.len(), ENTRIES.len());
    }

    #[test]
    fn the_selection_clamps_inside_the_matches() {
        let mut palette = Palette::new();
        palette.move_by(-5);
        assert_eq!(palette.selected().map(|e| e.keys), Some(":settings"));
        palette.move_by(1000);
        assert_eq!(
            palette.selected().map(|e| e.keys),
            ENTRIES.last().map(|e| e.keys)
        );
    }

    #[test]
    fn the_notes_rows_are_listed_and_runnable() {
        let notes = ENTRIES
            .iter()
            .find(|entry| entry.keys == ":notes")
            .expect("the notes listing row");
        assert_eq!(notes.command, Some(":notes"));
        assert!(
            notes.help.contains(":notes rm"),
            "the removal hint is visible"
        );
        let note = ENTRIES
            .iter()
            .find(|entry| entry.keys == ":note")
            .expect("the hand-seed row");
        assert_eq!(note.command, Some(":note"));
    }

    #[test]
    fn every_typed_command_parses_as_a_builtin() {
        // The palette runs its rows through the command parser, so every row
        // with a command must be a recognized built-in (not `Unknown`).
        for entry in ENTRIES.iter().filter(|e| e.command.is_some()) {
            let command = entry.command.unwrap_or_default();
            let parsed = crate::input::builtins::parse_line(command);
            assert!(
                matches!(
                    parsed,
                    Some(crate::input::builtins::Builtin::Settings)
                        | Some(crate::input::builtins::Builtin::Help)
                        | Some(crate::input::builtins::Builtin::ReadOnly)
                        | Some(crate::input::builtins::Builtin::Skills)
                        | Some(crate::input::builtins::Builtin::Journal)
                        | Some(crate::input::builtins::Builtin::Undo)
                        | Some(crate::input::builtins::Builtin::Explain)
                        | Some(crate::input::builtins::Builtin::Export { .. })
                        | Some(crate::input::builtins::Builtin::Resume)
                        | Some(crate::input::builtins::Builtin::Memory { .. })
                        | Some(crate::input::builtins::Builtin::Notes { .. })
                        | Some(crate::input::builtins::Builtin::Note { .. })
                        | Some(crate::input::builtins::Builtin::Trust { .. })
                        | Some(crate::input::builtins::Builtin::Afk)
                        | Some(crate::input::builtins::Builtin::New)
                        | Some(crate::input::builtins::Builtin::Compress { .. })
                ),
                "palette row {command:?} is not a known built-in"
            );
        }
    }
}
