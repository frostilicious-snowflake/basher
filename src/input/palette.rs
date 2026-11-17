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
    /// The Fluent key for the help text (resolved at render time).
    pub help_key: &'static str,
    /// The exact line to run, for the typed commands (`None` for a key
    /// binding — those are pressed, not run).
    pub command: Option<&'static str>,
}

/// The localized help text for an entry.
#[must_use]
pub fn help_text(entry: &Entry) -> String {
    crate::i18n::t(entry.help_key)
}

/// The palette's rows, in display order: the typed commands first (they can be
/// run from the palette), then the key bindings.
pub const ENTRIES: &[Entry] = &[
    Entry {
        keys: ":settings",
        help_key: "palette-settings",
        command: Some(":settings"),
    },
    Entry {
        keys: ":new",
        help_key: "palette-new",
        command: Some(":new"),
    },
    Entry {
        keys: ":compress",
        help_key: "palette-compress",
        command: Some(":compress"),
    },
    Entry {
        keys: ":resume",
        help_key: "palette-resume",
        command: Some(":resume"),
    },
    Entry {
        keys: ":undo",
        help_key: "palette-undo",
        command: Some(":undo"),
    },
    Entry {
        keys: ":explain",
        help_key: "palette-explain",
        command: Some(":explain"),
    },
    Entry {
        keys: ":export",
        help_key: "palette-export",
        command: Some(":export"),
    },
    Entry {
        keys: ":export clip",
        help_key: "palette-export-clip",
        command: Some(":export clip"),
    },
    Entry {
        keys: ":copy",
        // Task 088 (DC-075): the text the mouse selected — `:copy` and
        // `Ctrl+Shift+C` are the same path (the drag copies on release).
        help_key: "palette-copy",
        command: Some(":copy"),
    },
    Entry {
        keys: ":ro",
        help_key: "palette-ro",
        command: Some(":ro"),
    },
    Entry {
        keys: ":afk",
        help_key: "palette-afk",
        command: Some(":afk"),
    },
    Entry {
        keys: ":go",
        // Task 109 (DC-096): AUTO — the assistant runs its commands with no
        // prompt, behind a confirmation, for this session only.
        help_key: "palette-go",
        command: Some(":go"),
    },
    Entry {
        keys: ":go off",
        help_key: "palette-go-off",
        command: Some(":go off"),
    },
    Entry {
        keys: ":trust",
        help_key: "palette-trust",
        command: Some(":trust"),
    },
    Entry {
        keys: ":memory",
        help_key: "palette-memory",
        command: Some(":memory"),
    },
    Entry {
        keys: ":notes",
        help_key: "palette-notes",
        command: Some(":notes"),
    },
    Entry {
        keys: ":note",
        help_key: "palette-note",
        command: Some(":note"),
    },
    Entry {
        keys: ":journal",
        help_key: "palette-journal",
        command: Some(":journal"),
    },
    Entry {
        keys: ":skills",
        help_key: "palette-skills",
        command: Some(":skills"),
    },
    Entry {
        keys: ":help",
        help_key: "palette-help",
        command: Some(":help"),
    },
    Entry {
        keys: ":kill",
        // Task 087: the assistant's running commands; Enter lists them, and
        // the notice explains `:kill <id|all> [force]`.
        help_key: "palette-kill",
        command: Some(":kill"),
    },
    Entry {
        keys: ":reset",
        // Task 108 (DC-093): the ownership escape — the `Ctrl+Alt+X` chord as
        // a typed command.
        help_key: "palette-reset",
        command: Some(":reset"),
    },
    Entry {
        keys: ":exit",
        // Task 084: the same help text as the Ctrl+Q row — `:exit`/`:quit`
        // and Ctrl+Q are the same gate.
        help_key: "palette-quit",
        command: Some(":exit"),
    },
    Entry {
        keys: "F1",
        help_key: "palette-help",
        command: None,
    },
    Entry {
        keys: "Ctrl+Space",
        help_key: "palette-ai",
        command: None,
    },
    Entry {
        keys: "Ctrl+K",
        help_key: "palette-compact",
        command: None,
    },
    Entry {
        keys: "Ctrl+R",
        help_key: "palette-history",
        command: None,
    },
    Entry {
        keys: "Ctrl+X",
        help_key: "palette-explain",
        command: None,
    },
    Entry {
        // Task 091 (DC-078): the panel's chord is platform-dependent, so the
        // row reads it from the one const the code (and the notices) use.
        keys: crate::input::PANEL_CHORD_TEXT,
        help_key: "palette-panel",
        command: None,
    },
    Entry {
        // Task 108 (DC-093): the scrollback is Basher's in every mode, so the
        // chord is worth listing — it is the one key that still works over a
        // full-screen app.
        keys: crate::input::Chord::Scroll.label(),
        help_key: "palette-scroll",
        command: None,
    },
    Entry {
        keys: "Alt+S / Alt+A / Alt+R",
        help_key: "palette-alts",
        command: None,
    },
    Entry {
        keys: "Ctrl+Q",
        help_key: "palette-quit",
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
                    || help_text(entry).to_lowercase().contains(&query)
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
            crate::i18n::t(notes.help_key).contains(":notes rm"),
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
                        | Some(crate::input::builtins::Builtin::Go { .. })
                        | Some(crate::input::builtins::Builtin::New)
                        | Some(crate::input::builtins::Builtin::Compress { .. })
                        | Some(crate::input::builtins::Builtin::Exit)
                        | Some(crate::input::builtins::Builtin::Kill { .. })
                        | Some(crate::input::builtins::Builtin::Copy)
                        | Some(crate::input::builtins::Builtin::Reset)
                ),
                "palette row {command:?} is not a known built-in"
            );
        }
    }
}
