//! In-shell built-in `:`-commands (DC-011).
//!
//! [`LineWatcher`] mirrors the shell's current readline line from the key
//! events Basher forwards, so that when Enter is pressed a built-in command
//! such as `:settings` can be intercepted *before* it reaches the PTY shell.
//!
//! The watcher is deliberately conservative, but it is no longer blind to the
//! cursor (DC-070) or silent about a line it cannot model (task 107, DC-092):
//! it tracks the edits whose meaning is the same in bash's and zsh's emacs mode
//! — plain characters, Backspace, Delete, the arrows, Home/End, the readline
//! twins `Ctrl+A/B/E/F`, the kill bindings `Ctrl+U/K/W/H` and the word edits
//! `Alt+B/F/D`. Everything else (history recall, completion, `Ctrl+R`, a yank,
//! unmodelled chords) degrades the mirror to [`Confidence::Stale`]: it keeps
//! the mirrored line as the best-known text instead of wiping it, and the app
//! reconciles that text with the terminal grid at Enter. Only
//! [`LineWatcher::disarm`] (a program owning the tty, or a full-screen app)
//! still discards the line and refuses to submit.
//!
//! The module is pure (no I/O) and fully unit-testable.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

/// A built-in command recognized at the shell prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Builtin {
    /// `:settings` — re-open the onboarding wizard (pre-filled).
    Settings,
    /// `:ro` (alias `:readonly`) — toggle read-only mode (DC-017).
    ReadOnly,
    /// `:skills` — list the installed skills (DC-023). Human inspection
    /// only: it lists, it never invokes.
    Skills,
    /// `:journal` — show journal/snapshot stats (DC-024).
    Journal,
    /// `:undo` — the undo list of recent destructive ops (DC-024): an
    /// inline list with preview and restore, not a notice.
    Undo,
    /// `:explain` — explain the last command output (task 017): starts an
    /// AI turn with the rolling output capture attached (the `Ctrl+X` path).
    Explain,
    /// `:export` (task 024) — render the current session as a Markdown
    /// transcript. `clip: false` writes `~/basher-session-<timestamp>.md`;
    /// `clip: true` (`:export clip`) copies it to the clipboard through
    /// [`crate::clipboard::copy`] (OSC 52, plus the macOS pasteboard).
    Export { clip: bool },
    /// `:resume` (task 020) — the session picker: a fuzzy-filterable list
    /// of saved conversations to restore the current AI conversation from.
    Resume,
    /// `:memory` (task 023) — list the stored NL→command memory (a
    /// one-line notice). `:memory rm <index-or-phrase>` deletes an entry
    /// (`rm: Some(target)`); the deletion is journaled as a tombstone.
    Memory { rm: Option<String> },
    /// `:notes` (task 054, DC-049) — list the AI notes (a one-line notice).
    /// `:notes rm <id|text>` tombstones one (`rm: Some(target)`).
    Notes { rm: Option<String> },
    /// `:note <text>` (task 054, DC-049) — hand-seed a note: the same store
    /// and validation as the model's `remember` tool, machine-scoped. A bare
    /// `:note` carries an empty text (the app prints the usage).
    Note { text: String },
    /// `:trust` (task 021) — list the session's trust rules (a one-line
    /// notice). `:trust clear` removes all of them.
    Trust { clear: bool },
    /// `:afk` (task 025) — toggle AFK mode (DC-030): read-only commands
    /// auto-run, mutating ones still ask. An approval-policy overlay only.
    Afk,
    /// `:go` / `:go off` (task 109, DC-096) — AUTO: let the session's commands
    /// run with no prompt. `:go` enables it behind a confirmation; `off: true`
    /// returns to the configured policy.
    Go { off: bool },
    /// `:new` (task 034) — start a fresh conversation (DC-033): the current
    /// one is saved (it stays resumable via `:resume`), the AI state is
    /// cleared, and the next turn starts from scratch.
    New,
    /// `:compress [focus]` (task 046) — compact the conversation *now*: the
    /// summary replaces the context (everything but the last exchange), the
    /// full history stays on disk, and the status strip's usage drops. The
    /// optional text steers the summary ("focus on the sidecar work").
    Compress { focus: Option<String> },
    /// `:help` (task 046) — open the command palette: every built-in and key
    /// binding in one searchable list (the same list `F1` opens).
    Help,
    /// `:exit` (aliases `:quit`, `:q`) — quit Basher (task 084): asks
    /// `quit Basher? [y/N]` first, so the command and the same words typed in
    /// AI mode share one gate. The teardown is Ctrl+Q's.
    Exit,
    /// `:kill` (task 087) — the terminal service's running commands. A bare
    /// `:kill` lists them (a one-line notice); `:kill <id|all> [force]` stops
    /// one — the id `run_command` reported, or an unambiguous fragment of it —
    /// or all of them. `force` sends SIGKILL instead of SIGTERM.
    Kill { target: Option<String>, force: bool },
    /// `:copy` (task 088, DC-075) — copy the current text selection (the
    /// mouse drag, or `Shift`+drag over an app that tracks the mouse) to the
    /// host clipboard through [`crate::clipboard::copy`] (OSC 52, plus the
    /// macOS pasteboard — DC-109). The copy key `Ctrl+Shift+C` does the same.
    Copy,
    /// `:reset` (task 108, DC-093) — the ownership escape: send `Ctrl+C` to
    /// the foreground job, then `reset` + `stty sane` to the shell, and clear
    /// a stuck alt-screen bit locally. The `Ctrl+Alt+X` chord does the same.
    Reset,
    /// A `:`-prefixed line that is not a known built-in. Carries the trimmed
    /// name *without* the leading colon (empty for a bare `:`).
    Unknown(String),
}

/// Parse a complete line as a built-in `:`-command (task 046): `None` when the
/// line is not a `:`-command at all, `Some(Unknown)` when it is one we do not
/// know.
///
/// Implemented by driving a fresh [`LineWatcher`] with the line's characters
/// and then Enter — the exact matching the shell prompt uses, so AI mode (where
/// a `:`-command must run instead of being sent to the model as chat) can never
/// drift from it.
#[must_use]
pub fn parse_line(line: &str) -> Option<Builtin> {
    let mut watcher = LineWatcher::new();
    for c in line.chars() {
        let _ = watcher.observe(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    watcher.observe(&KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

/// How much the mirror trusts its own copy of the shell's line (task 107).
///
/// `Exact` is the normal state: every key the shell saw was one the mirror
/// models. `Stale` means a key whose effect the mirror cannot model (Tab
/// completion, `Up`/`Down` history recall, `Ctrl+R`, a yank, an unmodelled
/// chord) may have rewritten the line — so the mirrored text is kept as the
/// *best-known* text but is no longer authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    /// The mirror is in sync with the shell's line editor.
    Exact,
    /// A key the mirror cannot model may have rewritten the line: the
    /// mirrored text is the best-known text, not the truth.
    Stale,
}

/// A line completed by an Enter that reached the shell, with how much the
/// mirror trusted it (task 107).
///
/// A built-in's Enter is swallowed and never recorded here, and an Enter on an
/// empty line records nothing (as before).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    /// The mirrored line (trimmed), the best-known text.
    pub line: String,
    /// Whether the mirror was still `Exact` at the Enter.
    pub confidence: Confidence,
}

/// Mirrors the shell's current readline line from the keys Basher forwards,
/// and reports a built-in command when Enter is pressed.
#[derive(Debug)]
pub struct LineWatcher {
    /// The mirrored current line (cleared whenever the watcher disarms).
    line: String,
    /// Byte offset of the cursor within `line` (DC-070).
    ///
    /// The mirror follows the edits whose meaning is the *same* in bash's and
    /// zsh's emacs mode: typing, Backspace, Delete, the arrows and
    /// Home/End — plus their readline control twins `Ctrl+A`/`Ctrl+B`/`Ctrl+E`
    /// /`Ctrl+F` and, since task 107, the kill bindings `Ctrl+U`/`Ctrl+K`/
    /// `Ctrl+W`/`Ctrl+H` and the word edits `Alt+B`/`Alt+F`/`Alt+D`.
    cursor: usize,
    /// How much the mirror trusts `line`: `None` when it is disarmed (a
    /// program owns the tty, or a full-screen app owns the screen), `Some`
    /// when it is armed with the given confidence (task 107).
    confidence: Option<Confidence>,
    /// The line completed by the most recent Enter that reached the shell
    /// (a built-in's Enter is swallowed and never recorded here).
    submitted: Option<Submission>,
    /// The raw line of the most recent Enter that was swallowed as a built-in
    /// (BR-016). The Enter never reaches the shell, so this is the only way the
    /// caller can record a `:`-command for the ↑/↓ recall. Consumed by
    /// [`LineWatcher::take_builtin_line`].
    builtin_line: Option<String>,
}

impl Default for LineWatcher {
    /// A fresh watcher, armed with an empty line.
    fn default() -> Self {
        Self {
            line: String::new(),
            cursor: 0,
            confidence: Some(Confidence::Exact),
            submitted: None,
            builtin_line: None,
        }
    }
}

impl LineWatcher {
    /// A fresh watcher, armed with an empty line.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe one key event, exactly as Basher sees it *before* forwarding
    /// the action to the PTY.
    ///
    /// Returns `Some(builtin)` when Enter was pressed on a recognized
    /// `:`-prefixed line; the caller must then swallow the Enter, erase the
    /// half-typed line in the shell, and run the built-in. Returns `None`
    /// for every other key (forward it as usual).
    #[must_use]
    pub fn observe(&mut self, key: &KeyEvent) -> Option<Builtin> {
        if key.kind != KeyEventKind::Press {
            return None;
        }
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        // `Ctrl+<letter>` reaches readline as a control byte. Only the twins
        // whose bindings agree across bash and zsh are modelled (DC-070).
        let control = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        // `Alt+<letter>` is readline's Meta; on Linux/macOS it arrives as
        // `Esc <letter>`, reported by crossterm as an `ALT` modifier.
        let alt = key.modifiers.contains(KeyModifiers::ALT)
            && !key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            // Plain printable character: extend the mirrored line at the
            // cursor. Modelled even while `Stale` (task 107): the best-known
            // text is still the best guess, so the mirror keeps appending at
            // the cursor instead of going silent.
            KeyCode::Char(c) if plain => {
                if self.armed() {
                    self.insert(c);
                }
                None
            }
            // Backspace: delete the character before the cursor.
            KeyCode::Backspace => {
                if self.armed() {
                    self.backspace();
                }
                None
            }
            // The arrows and Home/End move the cursor without changing the
            // line. They are modelled (DC-070) precisely because a *pure*
            // cursor move used to disarm the mirror: the prose was then handed
            // to the shell, and zsh's glob expansion answered with the cryptic
            // `unknown file attribute:` instead of the assistant.
            KeyCode::Left => {
                if self.armed() {
                    self.move_left();
                }
                None
            }
            KeyCode::Right => {
                if self.armed() {
                    self.move_right();
                }
                None
            }
            KeyCode::Home => {
                if self.armed() {
                    self.cursor = 0;
                }
                None
            }
            KeyCode::End => {
                if self.armed() {
                    self.cursor = self.line.len();
                }
                None
            }
            // Delete: remove the character under the cursor.
            KeyCode::Delete => {
                if self.armed() {
                    self.delete_forward();
                }
                None
            }
            // The readline control twins of the movement above — the same in
            // bash and zsh emacs mode: Ctrl+A beginning-of-line, Ctrl+B
            // backward-char, Ctrl+E end-of-line, Ctrl+F forward-char.
            KeyCode::Char('a' | 'A') if control => {
                if self.armed() {
                    self.cursor = 0;
                }
                None
            }
            KeyCode::Char('b' | 'B') if control => {
                if self.armed() {
                    self.move_left();
                }
                None
            }
            KeyCode::Char('e' | 'E') if control => {
                if self.armed() {
                    self.cursor = self.line.len();
                }
                None
            }
            KeyCode::Char('f' | 'F') if control => {
                if self.armed() {
                    self.move_right();
                }
                None
            }
            // The kill bindings and word edits (task 107). These are modelled
            // rather than disarming: a prose line edited with `Ctrl+U`/`Ctrl+W`
            // used to be dropped and then run in the shell. `Ctrl+U` is
            // `unix-line-discard` (kill to the start), `Ctrl+K` `kill-line`
            // (kill to the end), `Ctrl+W` `unix-word-rubout` (kill the
            // whitespace-delimited word before the cursor), `Ctrl+H` is the
            // backspace byte, and `Alt+B`/`Alt+F`/`Alt+D` are
            // backward-word/forward-word/kill-word. A shell in vi mode
            // (`set -o vi`) is a documented residual (a miss, never a false
            // fire).
            KeyCode::Char('u' | 'U') if control => {
                if self.armed() {
                    self.kill_to_start();
                }
                None
            }
            KeyCode::Char('k' | 'K') if control => {
                if self.armed() {
                    self.kill_to_end();
                }
                None
            }
            KeyCode::Char('w' | 'W') if control => {
                if self.armed() {
                    self.kill_word_backward();
                }
                None
            }
            KeyCode::Char('h' | 'H') if control => {
                if self.armed() {
                    self.backspace();
                }
                None
            }
            KeyCode::Char('b' | 'B') if alt => {
                if self.armed() {
                    self.move_word_backward();
                }
                None
            }
            KeyCode::Char('f' | 'F') if alt => {
                if self.armed() {
                    self.move_word_forward();
                }
                None
            }
            KeyCode::Char('d' | 'D') if alt => {
                if self.armed() {
                    self.kill_word_forward();
                }
                None
            }
            // Enter: evaluate the line, then start a fresh armed mirror.
            KeyCode::Enter => {
                let candidate = self.line.trim().to_owned();
                let confidence = self.confidence;
                self.line.clear();
                self.cursor = 0;
                self.confidence = Some(Confidence::Exact);
                self.builtin_line = None;
                // Record the completed line (it is about to reach the shell)
                // so the app can do its sticky-conversation bookkeeping. A
                // `Stale` line is recorded too (task 107): the app reconciles
                // it with the grid before routing, so no submission escapes
                // the record.
                if let Some(confidence) = confidence {
                    if !candidate.is_empty() {
                        self.submitted = Some(Submission {
                            line: candidate.clone(),
                            confidence,
                        });
                    }
                }
                // A built-in is intercepted only from an `Exact` mirror: a
                // `Stale` line may not be what the shell holds, so swallowing
                // its Enter could erase the user's real line (a false fire). A
                // miss is acceptable; the app reconciles the stale line instead.
                if confidence == Some(Confidence::Exact) {
                    if let Some(rest) = candidate.strip_prefix(':') {
                        // A built-in's Enter is swallowed: the line never
                        // reaches the shell, so it is not a submission.
                        self.submitted = None;
                        self.builtin_line = Some(candidate.clone());
                        return if rest == "settings" {
                            // Case-sensitive match.
                            Some(Builtin::Settings)
                        } else if rest == "ro" || rest == "readonly" {
                            // `:ro` is canonical; `:readonly` is an alias.
                            Some(Builtin::ReadOnly)
                        } else if rest == "skills" {
                            // Human inspection only (DC-023): a listing,
                            // never an invocation.
                            Some(Builtin::Skills)
                        } else if rest == "journal" {
                            // Journal stats (DC-024): a notice, not a
                            // modification.
                            Some(Builtin::Journal)
                        } else if rest == "undo" {
                            // The undo list (DC-024): an interactive
                            // overlay, not a notice.
                            Some(Builtin::Undo)
                        } else if rest == "explain" {
                            // Explain the last output (task 017): the
                            // Ctrl+X path as a typed command.
                            Some(Builtin::Explain)
                        } else if rest == "export" {
                            // Transcript export (task 024): a file in the
                            // home directory.
                            Some(Builtin::Export { clip: false })
                        } else if rest == "export clip" {
                            // The same content to the clipboard via OSC 52.
                            Some(Builtin::Export { clip: true })
                        } else if rest == "resume" {
                            // The session picker (task 020): an interactive
                            // overlay, like `:undo`.
                            Some(Builtin::Resume)
                        } else if rest == "memory" {
                            // The NL→command memory listing (task 023): a
                            // one-line notice, not an overlay.
                            Some(Builtin::Memory { rm: None })
                        } else if let Some(target) = rest.strip_prefix("memory rm ") {
                            // `:memory rm <index-or-phrase>` (task 023); a
                            // bare `:memory rm` is a typo, not a delete.
                            let target = target.trim();
                            if target.is_empty() {
                                Some(Builtin::Unknown("memory rm".to_owned()))
                            } else {
                                Some(Builtin::Memory {
                                    rm: Some(target.to_owned()),
                                })
                            }
                        } else if rest == "notes" {
                            // The AI notes listing (task 054, DC-049): a
                            // one-line notice. `:memory` stays the input
                            // phrase store — two different stores, two names.
                            Some(Builtin::Notes { rm: None })
                        } else if let Some(target) = rest.strip_prefix("notes rm ") {
                            // `:notes rm <id|text>`; a bare `:notes rm` is a
                            // typo, not a delete.
                            let target = target.trim();
                            if target.is_empty() {
                                Some(Builtin::Unknown("notes rm".to_owned()))
                            } else {
                                Some(Builtin::Notes {
                                    rm: Some(target.to_owned()),
                                })
                            }
                        } else if rest == "note" {
                            // Bare `:note`: the app prints the usage.
                            Some(Builtin::Note {
                                text: String::new(),
                            })
                        } else if let Some(text) = rest.strip_prefix("note ") {
                            // `:note <text>`: hand-seed a note (task 054).
                            let text = text.trim();
                            if text.is_empty() {
                                Some(Builtin::Note {
                                    text: String::new(),
                                })
                            } else {
                                Some(Builtin::Note {
                                    text: text.to_owned(),
                                })
                            }
                        } else if rest == "trust" {
                            // The session's trust rules (task 021): a
                            // one-line notice, not an overlay.
                            Some(Builtin::Trust { clear: false })
                        } else if rest == "trust clear" {
                            Some(Builtin::Trust { clear: true })
                        } else if rest == "afk" {
                            // AFK mode toggle (task 025, DC-030).
                            Some(Builtin::Afk)
                        } else if rest == "go" {
                            // AUTO (task 109, DC-096): enable behind the
                            // confirmation the app raises.
                            Some(Builtin::Go { off: false })
                        } else if rest == "go off" {
                            // Back to the configured policy.
                            Some(Builtin::Go { off: true })
                        } else if rest == "new" {
                            // A fresh conversation (task 034, DC-033).
                            Some(Builtin::New)
                        } else if rest == "help" || rest == "commands" {
                            // The command palette (task 046).
                            Some(Builtin::Help)
                        } else if rest == "exit" || rest == "quit" || rest == "q" {
                            // Quit Basher (task 084): `:exit` is canonical,
                            // `:quit`/`:q` are aliases. The app asks first —
                            // the Enter is swallowed here like any built-in's.
                            Some(Builtin::Exit)
                        } else if rest == "kill" {
                            // The running commands of this conversation
                            // (task 087): a one-line listing, like `:memory`.
                            Some(Builtin::Kill {
                                target: None,
                                force: false,
                            })
                        } else if rest == "copy" {
                            // Copy the mouse selection (task 088, DC-075).
                            Some(Builtin::Copy)
                        } else if rest == "reset" {
                            // The ownership escape (task 108, DC-093): the
                            // `Ctrl+Alt+X` chord as a typed command.
                            Some(Builtin::Reset)
                        } else if let Some(args) = rest.strip_prefix("kill ") {
                            // `:kill <id|all> [force]`: stop one command (a
                            // unique fragment of its id is enough) or all of
                            // them; `force` is SIGKILL. A bare `:kill force`
                            // lists, like `:kill`.
                            let mut force = false;
                            let mut target: Option<String> = None;
                            for word in args.split_whitespace() {
                                if word == "force" {
                                    force = true;
                                } else if target.is_none() {
                                    target = Some(word.to_owned());
                                }
                            }
                            Some(Builtin::Kill { target, force })
                        } else if rest == "compress" {
                            // Compact the conversation now (task 046).
                            Some(Builtin::Compress { focus: None })
                        } else if let Some(focus) = rest.strip_prefix("compress ") {
                            // `:compress <focus>` steers the summary.
                            let focus = focus.trim();
                            if focus.is_empty() {
                                Some(Builtin::Compress { focus: None })
                            } else {
                                Some(Builtin::Compress {
                                    focus: Some(focus.to_owned()),
                                })
                            }
                        } else {
                            Some(Builtin::Unknown(rest.to_owned()))
                        };
                    }
                }
                None
            }
            // Any other key: the mirror cannot model what readline did with it
            // (history recall, completion, `Ctrl+R`, a yank, an unmodelled
            // chord). It degrades to `Stale` and **keeps** the mirrored line
            // and cursor as the best-known text (task 107) — it never wipes
            // the line as if nothing were typed. An armed mirror stays armed;
            // a disarmed one stays disarmed.
            _ => {
                self.go_stale();
                None
            }
        }
    }

    /// Observe a pasted chunk that is being forwarded to the shell (task 064).
    ///
    /// A bracketed paste arrives as one `Event::Paste(text)` and the shell's
    /// readline inserts the text at the cursor — which the mirror now tracks
    /// (DC-070), so the paste is inserted where the cursor stands (a plain
    /// append at a fresh prompt). Without this the pasted text was never
    /// mirrored, the pre-shell intent routing (DC-044) saw no line, and a
    /// pasted phrase reached the assistant as only its first word (the 127
    /// seam's bare-command fallback).
    ///
    /// A paste that cannot be mirrored — it contains a control character (a
    /// line break would make readline run each line) — disarms it, so the miss
    /// stays a miss and never falsely fires.
    pub fn observe_paste(&mut self, text: &str) {
        if !self.armed() {
            return;
        }
        if text.chars().any(char::is_control) {
            self.disarm();
            return;
        }
        self.line.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    /// The byte length of the character before the cursor (0 at the start).
    fn prev_char_len(&self) -> usize {
        self.line[..self.cursor]
            .chars()
            .next_back()
            .map_or(0, char::len_utf8)
    }

    /// Insert one character at the cursor.
    fn insert(&mut self, c: char) {
        self.line.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Delete the character before the cursor (readline `backward-delete-char`).
    fn backspace(&mut self) {
        let len = self.prev_char_len();
        if len > 0 {
            self.cursor -= len;
            self.line.replace_range(self.cursor..self.cursor + len, "");
        }
    }

    /// Delete the character under the cursor (readline `delete-char`).
    fn delete_forward(&mut self) {
        if let Some(c) = self.line[self.cursor..].chars().next() {
            self.line
                .replace_range(self.cursor..self.cursor + c.len_utf8(), "");
        }
    }

    /// Move the cursor one character left (readline `backward-char`).
    fn move_left(&mut self) {
        self.cursor -= self.prev_char_len();
    }

    /// Move the cursor one character right (readline `forward-char`).
    fn move_right(&mut self) {
        if let Some(c) = self.line[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }

    /// Kill from the cursor to the start of the line (readline
    /// `unix-line-discard`, `Ctrl+U`; task 107).
    fn kill_to_start(&mut self) {
        self.line.drain(..self.cursor);
        self.cursor = 0;
    }

    /// Kill from the cursor to the end of the line (readline `kill-line`,
    /// `Ctrl+K`; task 107).
    fn kill_to_end(&mut self) {
        self.line.truncate(self.cursor);
    }

    /// Kill the whitespace-delimited word before the cursor (readline
    /// `unix-word-rubout`, `Ctrl+W`; task 107).
    fn kill_word_backward(&mut self) {
        let end = word_start_before(&self.line, self.cursor);
        self.line.replace_range(end..self.cursor, "");
        self.cursor = end;
    }

    /// Kill the word after the cursor (readline `kill-word`, `Alt+D`; task
    /// 107): the whitespace before it and the word's characters.
    fn kill_word_forward(&mut self) {
        let end = word_end_after(&self.line, self.cursor);
        self.line.replace_range(self.cursor..end, "");
    }

    /// Move the cursor to the start of the word before it (readline
    /// `backward-word`, `Alt+B`; task 107).
    fn move_word_backward(&mut self) {
        self.cursor = word_start_before(&self.line, self.cursor);
    }

    /// Move the cursor past the word after it (readline `forward-word`,
    /// `Alt+F`; task 107).
    fn move_word_forward(&mut self) {
        self.cursor = word_end_after(&self.line, self.cursor);
    }

    /// Degrade to [`Confidence::Stale`] (task 107): keep the mirrored line and
    /// cursor as the best-known text. A disarmed mirror stays disarmed.
    fn go_stale(&mut self) {
        if self.confidence.is_some() {
            self.confidence = Some(Confidence::Stale);
        }
    }

    /// The line completed by the most recent Enter that reached the shell,
    /// consumed (returns `None` the second time, and `None` when the last
    /// Enter was on an empty line or on a swallowed built-in). The submission
    /// carries the mirror's confidence at the Enter (task 107).
    #[must_use]
    pub fn take_submitted_line(&mut self) -> Option<Submission> {
        self.submitted.take()
    }

    /// The raw line of a built-in Enter that was just swallowed (BR-016),
    /// consumed (returns `None` the second time, and when the last Enter was
    /// not a built-in). Used to record `:`-commands for the ↑/↓ recall.
    #[must_use]
    pub fn take_builtin_line(&mut self) -> Option<String> {
        self.builtin_line.take()
    }

    /// The mirrored line (empty when the watcher is disarmed).
    #[must_use]
    pub fn line(&self) -> &str {
        &self.line
    }

    /// Whether the mirror is armed (in sync or degraded to `Stale`).
    #[must_use]
    pub fn armed(&self) -> bool {
        self.confidence.is_some()
    }

    /// The mirror's confidence: `None` when disarmed, otherwise how much the
    /// mirrored line is trusted (task 107).
    // Part of the mirror's accessor set (used by the unit tests).
    #[allow(dead_code)]
    #[must_use]
    pub fn confidence(&self) -> Option<Confidence> {
        self.confidence
    }

    /// Whether the mirrored cursor is at the end of the line (DC-070).
    ///
    /// The ghost-text acceptance appends bytes that it computed from the whole
    /// line, so it is only valid at the end; with the cursor mid-line readline
    /// inserts them where the cursor stands, which the acceptance path does not
    /// model.
    #[must_use]
    pub fn cursor_at_end(&self) -> bool {
        self.cursor >= self.line.len()
    }

    /// Re-sync the mirror to a known line (used after the ghost-text
    /// acceptance has written real bytes to the shell that the key mirror
    /// did not itself produce).
    pub fn sync(&mut self, line: &str) {
        self.line = line.to_owned();
        // The caller's known line is what the shell shows with the cursor at
        // the end (the ghost-text acceptance appends, it never moves back).
        self.cursor = self.line.len();
        self.confidence = Some(Confidence::Exact);
    }

    /// Re-arm the mirror at an empty line: the shell is at a fresh prompt.
    ///
    /// Called when a turn's transcript is committed: the commit writes one
    /// newline to the shell, so readline is at an empty line regardless of
    /// what the user pressed while the turn or a choice owned the keyboard.
    /// Several of those keys (`Esc`, arrows, `Ctrl+C`, ...) disarm the
    /// conservative mirror, and a disarmed mirror would forward the next
    /// `:`-command to bash instead of intercepting it (observed as
    /// `bash: :settings: command not found` right after a turn committed).
    /// This is the *inverse* of the usual miss-not-misfire direction: the
    /// caller knows the shell state (a committed turn leaves an empty
    /// line), so re-arming cannot falsely fire.
    pub fn rearm_at_prompt(&mut self) {
        self.sync("");
    }

    /// Disarm the mirror and forget the mirrored line (task 057).
    ///
    /// Called when a full-screen app takes the alternate screen: its keys
    /// are not shell input, the shell's line editor is not visible, and the
    /// mirror must never treat the app's typing plus Enter as a submitted
    /// shell line. A later Enter can only miss, never falsely fire.
    pub fn disarm(&mut self) {
        self.line.clear();
        self.cursor = 0;
        self.confidence = None;
        self.submitted = None;
        self.builtin_line = None;
    }
}

/// The byte offset of the start of the word before `cursor` (readline
/// `backward-word`): skip whitespace backwards, then the word's characters.
fn word_start_before(line: &str, cursor: usize) -> usize {
    let before = &line[..cursor];
    let mut end = before.len();
    while let Some(c) = before[..end].chars().next_back() {
        if c.is_whitespace() {
            end -= c.len_utf8();
        } else {
            break;
        }
    }
    while let Some(c) = before[..end].chars().next_back() {
        if c.is_whitespace() {
            break;
        }
        end -= c.len_utf8();
    }
    end
}

/// The byte offset just past the word after `cursor` (readline `forward-word`):
/// skip whitespace forwards, then the word's characters.
fn word_end_after(line: &str, cursor: usize) -> usize {
    let after = &line[cursor..];
    let mut pos = 0;
    for c in after.chars() {
        if c.is_whitespace() {
            pos += c.len_utf8();
        } else {
            break;
        }
    }
    for c in after[pos..].chars() {
        if c.is_whitespace() {
            break;
        }
        pos += c.len_utf8();
    }
    cursor + pos
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    /// Type a whole string into the watcher, key by key.
    fn type_str(watcher: &mut LineWatcher, text: &str) {
        for c in text.chars() {
            assert!(watcher.observe(&press(KeyCode::Char(c))).is_none());
        }
    }

    #[test]
    fn settings_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":settings");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Settings)
        );
    }

    #[test]
    fn exit_command_and_its_aliases_are_intercepted() {
        // Task 084: `:exit` is canonical, `:quit` and `:q` are aliases. The
        // Enter is swallowed (the app asks before it tears anything down), so
        // the line is not a submission.
        for line in [":exit", ":quit", ":q"] {
            let mut watcher = LineWatcher::new();
            type_str(&mut watcher, line);
            assert_eq!(
                watcher.observe(&press(KeyCode::Enter)),
                Some(Builtin::Exit),
                "{line} must be the exit built-in"
            );
            assert_eq!(watcher.take_submitted_line(), None);
        }
        // A longer word that merely starts with it is not a match.
        for line in [":quitter", ":exit now", ":quiet"] {
            let mut watcher = LineWatcher::new();
            type_str(&mut watcher, line);
            assert!(
                matches!(
                    watcher.observe(&press(KeyCode::Enter)),
                    Some(Builtin::Unknown(_))
                ),
                "{line} must stay unknown"
            );
        }
    }

    #[test]
    fn reset_command_is_intercepted_and_swallows_its_enter() {
        // Task 108 (DC-093): the ownership escape as a typed command.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":reset");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Reset)
        );
        assert_eq!(
            watcher.take_submitted_line(),
            None,
            "a built-in's Enter never reaches the shell"
        );
        // A longer word that merely starts with it is not a match.
        for line in [":resetter", ":reset now", ":reset all"] {
            let mut watcher = LineWatcher::new();
            type_str(&mut watcher, line);
            assert!(
                matches!(
                    watcher.observe(&press(KeyCode::Enter)),
                    Some(Builtin::Unknown(_))
                ),
                "{line} must stay unknown"
            );
        }
    }

    #[test]
    fn kill_command_lists_and_stops_by_id() {
        // Task 087: `:kill` lists the terminal service's running commands; a
        // target (with an optional `force`, in either order) asks to stop one;
        // the Enter is swallowed like any built-in's.
        for (line, target, force) in [
            (":kill", None, false),
            (":kill all", Some("all"), false),
            (":kill abc123", Some("abc123"), false),
            (":kill abc123 force", Some("abc123"), true),
            (":kill force abc123", Some("abc123"), true),
        ] {
            let mut watcher = LineWatcher::new();
            type_str(&mut watcher, line);
            assert_eq!(
                watcher.observe(&press(KeyCode::Enter)),
                Some(Builtin::Kill {
                    target: target.map(str::to_owned),
                    force,
                }),
                "{line} must parse"
            );
            assert_eq!(watcher.take_submitted_line(), None, "{line} is intercepted");
        }
        for line in [":killer", ":killx 1"] {
            let mut watcher = LineWatcher::new();
            type_str(&mut watcher, line);
            assert!(
                matches!(
                    watcher.observe(&press(KeyCode::Enter)),
                    Some(Builtin::Unknown(_))
                ),
                "{line} must stay unknown"
            );
        }
    }

    #[test]
    fn copy_command_is_intercepted() {
        // Task 088 (DC-075): `:copy` copies the mouse selection; anything
        // longer is not a built-in.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":copy");
        assert_eq!(watcher.observe(&press(KeyCode::Enter)), Some(Builtin::Copy));
        assert_eq!(watcher.take_submitted_line(), None);
        for line in [":copy all", ":copier"] {
            let mut watcher = LineWatcher::new();
            type_str(&mut watcher, line);
            assert!(
                matches!(
                    watcher.observe(&press(KeyCode::Enter)),
                    Some(Builtin::Unknown(_))
                ),
                "{line} must stay unknown"
            );
        }
    }

    #[test]
    fn ordinary_lines_are_not_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "ls");
        assert_eq!(watcher.observe(&press(KeyCode::Enter)), None);
    }

    #[test]
    fn typos_report_the_unknown_name() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":se.ttings");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("se.ttings".to_owned()))
        );
    }

    #[test]
    fn unknown_command_carries_the_name_without_the_colon() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":xyz");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("xyz".to_owned()))
        );
    }

    #[test]
    fn settings_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Settings");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Settings".to_owned()))
        );
    }

    #[test]
    fn backspace_edits_the_tracked_line() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":settings");
        assert!(watcher.observe(&press(KeyCode::Backspace)).is_none());
        assert!(watcher.observe(&press(KeyCode::Char('s'))).is_none());
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Settings)
        );
    }

    #[test]
    fn backspace_beyond_start_is_a_noop() {
        let mut watcher = LineWatcher::new();
        assert!(watcher.observe(&press(KeyCode::Backspace)).is_none());
        assert!(watcher.observe(&press(KeyCode::Backspace)).is_none());
        assert_eq!(watcher.line, "");
    }

    #[test]
    fn ctrl_u_kills_to_line_start_and_stays_exact() {
        // Task 107: Ctrl+U is modelled (kill to the start), so a prose line
        // edited with it is no longer dropped and run in the shell.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "ls -la /tmp");
        assert!(watcher.observe(&ctrl(KeyCode::Char('u'))).is_none());
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
        assert_eq!(watcher.line(), "");
        // The line keeps tracking from the kill point.
        type_str(&mut watcher, "pwd");
        assert_eq!(watcher.line(), "pwd");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
    }

    #[test]
    fn ctrl_u_kills_only_to_the_start_with_the_cursor_mid_line() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "echo hello");
        for _ in 0..5 {
            assert!(watcher.observe(&press(KeyCode::Left)).is_none());
        }
        // The cursor sits after `echo `; Ctrl+U kills `echo ` only.
        assert!(watcher.observe(&ctrl(KeyCode::Char('u'))).is_none());
        assert_eq!(watcher.line(), "hello");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
    }

    #[test]
    fn ctrl_k_kills_to_end_and_stays_exact() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "echo hello");
        for _ in 0..5 {
            assert!(watcher.observe(&press(KeyCode::Left)).is_none());
        }
        assert!(watcher.observe(&ctrl(KeyCode::Char('k'))).is_none());
        assert_eq!(watcher.line(), "echo ");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
    }

    #[test]
    fn ctrl_w_kills_the_previous_word_and_stays_exact() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "git commit -m");
        assert!(watcher.observe(&ctrl(KeyCode::Char('w'))).is_none());
        assert_eq!(watcher.line(), "git commit ");
        // A second kill takes the previous word; the trailing space goes with
        // it (readline's unix-word-rubout).
        assert!(watcher.observe(&ctrl(KeyCode::Char('w'))).is_none());
        assert_eq!(watcher.line(), "git ");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
    }

    #[test]
    fn ctrl_h_is_backspace() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "ls -l");
        assert!(watcher.observe(&ctrl(KeyCode::Char('h'))).is_none());
        assert_eq!(watcher.line(), "ls -");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
    }

    #[test]
    fn alt_word_edits_move_and_kill_and_stay_exact() {
        fn alt(watcher: &mut LineWatcher, c: char) {
            assert!(watcher
                .observe(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT))
                .is_none());
        }
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "git commit now");
        // Alt+B: back to the start of `now`; Alt+F: forward to its end.
        alt(&mut watcher, 'b');
        alt(&mut watcher, 'f');
        type_str(&mut watcher, "X");
        assert_eq!(watcher.line(), "git commit nowX");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
        // Alt+B: start of `nowX`; Alt+D kills it.
        alt(&mut watcher, 'b');
        alt(&mut watcher, 'd');
        assert_eq!(watcher.line(), "git commit ");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
        // Alt+B again skips the space and lands at the start of `commit`.
        alt(&mut watcher, 'b');
        type_str(&mut watcher, "X");
        assert_eq!(watcher.line(), "git Xcommit ");
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
    }

    #[test]
    fn history_and_completion_keys_go_stale_and_keep_the_line() {
        // Readline edits that replace the line wholesale (history recall,
        // completion, `Ctrl+R`, a yank) or genuinely differ per shell degrade
        // the mirror to `Stale` — but keep the best-known text (task 107).
        for code in [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Tab,
            KeyCode::Esc,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Insert,
            KeyCode::F(1),
        ] {
            let mut watcher = LineWatcher::new();
            type_str(&mut watcher, ":setti");
            assert!(watcher.observe(&press(code)).is_none());
            assert_eq!(
                watcher.confidence(),
                Some(Confidence::Stale),
                "{code:?} must degrade the mirror to Stale"
            );
            assert_eq!(watcher.line(), ":setti", "{code:?} must keep the line");
            // A printable char still appends at the cursor while stale.
            type_str(&mut watcher, "ngs");
            assert_eq!(watcher.line(), ":settings");
            // Enter from Stale records the line but does not intercept a
            // built-in (a stale line may not be what the shell holds).
            assert_eq!(watcher.observe(&press(KeyCode::Enter)), None);
            assert_eq!(
                watcher.take_submitted_line(),
                Some(Submission {
                    line: ":settings".to_owned(),
                    confidence: Confidence::Stale,
                })
            );
        }
    }

    #[test]
    fn enter_from_a_stale_mirror_reports_the_line_with_stale_confidence() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "can you search online");
        // Tab mid-line: the mirror cannot model completion.
        assert!(watcher.observe(&press(KeyCode::Tab)).is_none());
        assert_eq!(watcher.confidence(), Some(Confidence::Stale));
        type_str(&mut watcher, " for shells?");
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(
            watcher.take_submitted_line(),
            Some(Submission {
                line: "can you search online for shells?".to_owned(),
                confidence: Confidence::Stale,
            })
        );
    }

    #[test]
    fn left_arrow_inserts_at_the_mirrored_cursor() {
        // A pure cursor move used to disarm the mirror: the prose then ran in
        // the shell (zsh answered with `unknown file attribute:`, DC-070).
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":setings"); // missing the second `t`
        for _ in 0..4 {
            assert!(watcher.observe(&press(KeyCode::Left)).is_none());
        }
        assert!(watcher.armed());
        type_str(&mut watcher, "t");
        assert_eq!(watcher.line(), ":settings");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Settings)
        );
    }

    #[test]
    fn home_right_and_delete_edit_the_mirrored_line() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":setings");
        assert!(watcher.observe(&press(KeyCode::Home)).is_none());
        for _ in 0..4 {
            assert!(watcher.observe(&press(KeyCode::Right)).is_none());
        }
        assert_eq!(watcher.line(), ":setings");
        // Insert the missing `t` at the cursor.
        type_str(&mut watcher, "t");
        assert_eq!(watcher.line(), ":settings");
        // Delete removes the character *under* the cursor: put the cursor
        // back on the `t` and delete it again — the round trip proves both
        // the cursor and the Delete semantics.
        assert!(watcher.observe(&press(KeyCode::Home)).is_none());
        for _ in 0..4 {
            assert!(watcher.observe(&press(KeyCode::Right)).is_none());
        }
        assert!(watcher.observe(&press(KeyCode::Delete)).is_none());
        assert_eq!(watcher.line(), ":setings");
        type_str(&mut watcher, "t");
        assert_eq!(watcher.line(), ":settings");
        assert!(watcher.armed());
    }

    #[test]
    fn ctrl_twins_move_the_mirrored_cursor() {
        // Ctrl+A/B/E/F are beginning-of-line, backward-char, end-of-line and
        // forward-char in both bash and zsh emacs mode.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":setings");
        assert!(watcher.observe(&ctrl(KeyCode::Char('a'))).is_none());
        for _ in 0..4 {
            assert!(watcher.observe(&ctrl(KeyCode::Char('f'))).is_none());
        }
        assert!(watcher.observe(&ctrl(KeyCode::Char('b'))).is_none());
        assert!(watcher.observe(&ctrl(KeyCode::Char('f'))).is_none());
        type_str(&mut watcher, "t");
        assert_eq!(watcher.line(), ":settings");
        assert!(watcher.armed());
        // Ctrl+E lands on the end: a second insert appends.
        assert!(watcher.observe(&ctrl(KeyCode::Char('e'))).is_none());
        type_str(&mut watcher, "!");
        assert_eq!(watcher.line(), ":settings!");
    }

    #[test]
    fn cursor_moves_keep_multibyte_edits_intact() {
        // The cursor is a *byte* offset, so a Swedish prompt line must not
        // split a multi-byte character.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "åäö");
        assert!(watcher.observe(&press(KeyCode::Left)).is_none());
        assert!(watcher.observe(&press(KeyCode::Backspace)).is_none());
        assert_eq!(watcher.line(), "åö");
        assert!(watcher.armed());
        assert!(watcher.observe(&press(KeyCode::End)).is_none());
        type_str(&mut watcher, "x");
        assert_eq!(watcher.line(), "åöx");
    }

    #[test]
    fn pasted_text_lands_at_the_mirrored_cursor() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "bc");
        assert!(watcher.observe(&press(KeyCode::Home)).is_none());
        watcher.observe_paste("a");
        assert_eq!(watcher.line(), "abc");
    }

    #[test]
    fn cursor_at_end_tracks_the_mirrored_cursor() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "ls -la");
        assert!(watcher.cursor_at_end());
        assert!(watcher.observe(&press(KeyCode::Left)).is_none());
        assert!(!watcher.cursor_at_end());
        assert!(watcher.observe(&press(KeyCode::End)).is_none());
        assert!(watcher.cursor_at_end());
        // A disarmed mirror holds an empty line, whose cursor is at the end.
        watcher.disarm();
        assert!(watcher.cursor_at_end());
    }

    #[test]
    fn enter_on_empty_line_is_none_and_resets() {
        let mut watcher = LineWatcher::new();
        assert_eq!(watcher.observe(&press(KeyCode::Enter)), None);
        type_str(&mut watcher, ":settings");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Settings)
        );
    }

    #[test]
    fn surrounding_whitespace_is_trimmed() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "  :settings  ");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Settings)
        );
    }

    #[test]
    fn a_builtin_enter_exposes_its_line_once_for_recall() {
        // BR-016: a swallowed built-in's raw line is available once, for the
        // ↑/↓ recall — the Enter never reaches the shell, so nothing else sees
        // the line.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":notes");
        assert!(matches!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Notes { rm: None })
        ));
        assert_eq!(watcher.take_builtin_line(), Some(":notes".to_owned()));
        assert_eq!(watcher.take_builtin_line(), None, "consumed once");
        // A line that reaches the shell is not a built-in and exposes nothing.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "ls -la");
        assert_eq!(watcher.observe(&press(KeyCode::Enter)), None);
        assert_eq!(watcher.take_builtin_line(), None);
    }

    #[test]
    fn ro_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":ro");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::ReadOnly)
        );
    }

    #[test]
    fn readonly_alias_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":readonly");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::ReadOnly)
        );
    }

    #[test]
    fn skills_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":skills");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Skills)
        );
    }

    #[test]
    fn journal_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":journal");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Journal)
        );
    }

    #[test]
    fn undo_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":undo");
        assert_eq!(watcher.observe(&press(KeyCode::Enter)), Some(Builtin::Undo));
    }

    #[test]
    fn explain_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":explain");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Explain)
        );
    }

    #[test]
    fn export_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":export");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Export { clip: false })
        );
    }

    #[test]
    fn export_clip_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":export clip");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Export { clip: true })
        );
    }

    #[test]
    fn resume_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":resume");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Resume)
        );
    }

    #[test]
    fn memory_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":memory");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Memory { rm: None })
        );
    }

    #[test]
    fn trust_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":trust");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Trust { clear: false })
        );
    }

    #[test]
    fn trust_clear_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":trust clear");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Trust { clear: true })
        );
    }

    #[test]
    fn trust_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Trust");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Trust".to_owned()))
        );
    }

    #[test]
    fn afk_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":afk");
        assert_eq!(watcher.observe(&press(KeyCode::Enter)), Some(Builtin::Afk));
    }

    #[test]
    fn afk_match_is_case_sensitive_and_exact() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":AFK");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("AFK".to_owned()))
        );
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":afk now");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("afk now".to_owned()))
        );
    }

    #[test]
    fn new_command_is_intercepted() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":new");
        assert_eq!(watcher.observe(&press(KeyCode::Enter)), Some(Builtin::New));
    }

    /// Task 109 (DC-096): `:go` and `:go off` are the AUTO built-ins, and the
    /// match is exact and case-sensitive like every other command.
    #[test]
    fn go_command_is_intercepted_with_its_off_form() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":go");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Go { off: false })
        );
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":go off");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Go { off: true })
        );
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":GO");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("GO".to_owned()))
        );
    }

    #[test]
    fn compress_command_is_intercepted_with_an_optional_focus() {
        assert_eq!(
            parse_line(":compress"),
            Some(Builtin::Compress { focus: None })
        );
        assert_eq!(
            parse_line(":compress  the sidecar work "),
            Some(Builtin::Compress {
                focus: Some("the sidecar work".to_owned())
            })
        );
        // A bare `:`compress<space>` is the same as no focus at all.
        assert_eq!(
            parse_line(":compress "),
            Some(Builtin::Compress { focus: None })
        );
        // Case-sensitive and exact, like every other built-in.
        assert_eq!(
            parse_line(":Compress"),
            Some(Builtin::Unknown("Compress".to_owned()))
        );
        assert_eq!(
            parse_line(":compressed"),
            Some(Builtin::Unknown("compressed".to_owned()))
        );
    }

    #[test]
    fn parse_line_only_matches_builtin_lines() {
        // Not a `:`-command at all: AI mode must send these to the model.
        assert_eq!(parse_line("explain the widget"), None);
        assert_eq!(parse_line(""), None);
        assert_eq!(parse_line("  :new  "), Some(Builtin::New));
        // A `:`-command we do not know still parses (so AI mode can hint
        // instead of asking the model to interpret it).
        assert_eq!(
            parse_line(":nope"),
            Some(Builtin::Unknown("nope".to_owned()))
        );
    }

    #[test]
    fn new_match_is_case_sensitive_and_exact() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":New");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("New".to_owned()))
        );
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":new now");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("new now".to_owned()))
        );
    }

    #[test]
    fn memory_rm_carries_the_index_target() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":memory rm 1");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Memory {
                rm: Some("1".to_owned())
            })
        );
    }

    #[test]
    fn memory_rm_carries_the_phrase_target() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":memory rm what is my folder");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Memory {
                rm: Some("what is my folder".to_owned())
            })
        );
    }

    #[test]
    fn bare_memory_rm_is_unknown() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":memory rm");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("memory rm".to_owned()))
        );
    }

    #[test]
    fn memory_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Memory");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Memory".to_owned()))
        );
    }

    #[test]
    fn notes_command_is_intercepted() {
        assert_eq!(parse_line(":notes"), Some(Builtin::Notes { rm: None }));
        assert_eq!(
            parse_line(":notes rm 3"),
            Some(Builtin::Notes {
                rm: Some("3".to_owned())
            })
        );
        assert_eq!(
            parse_line(":notes rm debian uses systemd"),
            Some(Builtin::Notes {
                rm: Some("debian uses systemd".to_owned())
            })
        );
        // A bare `:notes rm` is a typo, like `:memory rm`.
        assert_eq!(
            parse_line(":notes rm"),
            Some(Builtin::Unknown("notes rm".to_owned()))
        );
        // Case-sensitive and exact, like every other built-in.
        assert_eq!(
            parse_line(":Notes"),
            Some(Builtin::Unknown("Notes".to_owned()))
        );
    }

    #[test]
    fn note_command_is_intercepted_with_its_text() {
        assert_eq!(
            parse_line(":note debian uses apt"),
            Some(Builtin::Note {
                text: "debian uses apt".to_owned()
            })
        );
        assert_eq!(
            parse_line(":note   the CPU has 8 cores  "),
            Some(Builtin::Note {
                text: "the CPU has 8 cores".to_owned()
            })
        );
        // Bare `:note` (and a trailing space) parses to the usage case.
        assert_eq!(
            parse_line(":note"),
            Some(Builtin::Note {
                text: String::new()
            })
        );
        assert_eq!(
            parse_line(":note "),
            Some(Builtin::Note {
                text: String::new()
            })
        );
        // `:notes` is a different command, not `:note` plus an s.
        assert_eq!(parse_line(":notes"), Some(Builtin::Notes { rm: None }));
    }

    #[test]
    fn resume_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Resume");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Resume".to_owned()))
        );
    }

    #[test]
    fn export_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Export");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Export".to_owned()))
        );
    }

    #[test]
    fn explain_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Explain");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Explain".to_owned()))
        );
    }

    #[test]
    fn undo_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Undo");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Undo".to_owned()))
        );
    }

    #[test]
    fn journal_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Journal");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Journal".to_owned()))
        );
    }

    #[test]
    fn skills_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":Skills");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("Skills".to_owned()))
        );
    }

    #[test]
    fn ro_match_is_case_sensitive() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":RO");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Unknown("RO".to_owned()))
        );
    }

    #[test]
    fn ordinary_line_is_reported_as_submitted_on_enter() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "ls -la");
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(
            watcher.take_submitted_line(),
            Some(Submission {
                line: "ls -la".to_owned(),
                confidence: Confidence::Exact,
            })
        );
        // Consumed: the second take is empty.
        assert_eq!(watcher.take_submitted_line(), None);
    }

    #[test]
    fn builtin_enter_does_not_report_a_submitted_line() {
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, ":settings");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Settings)
        );
        assert_eq!(watcher.take_submitted_line(), None);
    }

    #[test]
    fn enter_on_empty_line_reports_no_submitted_line() {
        let mut watcher = LineWatcher::new();
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(watcher.take_submitted_line(), None);
    }

    #[test]
    fn the_accessors_expose_the_mirror() {
        let mut watcher = LineWatcher::new();
        assert_eq!(watcher.line(), "");
        assert!(watcher.armed());
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
        type_str(&mut watcher, "ls -la");
        assert_eq!(watcher.line(), "ls -la");
        assert!(watcher.armed());
        // A modelled kill empties the line but keeps the mirror armed.
        assert!(watcher.observe(&ctrl(KeyCode::Char('u'))).is_none());
        assert_eq!(watcher.line(), "");
        assert!(watcher.armed());
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
        // `disarm` empties the line and drops the confidence entirely.
        watcher.disarm();
        assert_eq!(watcher.line(), "");
        assert!(!watcher.armed());
        assert_eq!(watcher.confidence(), None);
    }

    #[test]
    fn sync_rearms_the_mirror_to_a_known_line() {
        let mut watcher = LineWatcher::new();
        // A key the mirror cannot model degrades it to Stale (task 107).
        assert!(watcher.observe(&press(KeyCode::Esc)).is_none());
        assert_eq!(watcher.confidence(), Some(Confidence::Stale));
        // `sync` re-arms it at Exact for a known line.
        watcher.sync("ls -la");
        assert!(watcher.armed());
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
        assert_eq!(watcher.line(), "ls -la");
        // The mirror now tracks from the synced line.
        assert!(watcher.observe(&press(KeyCode::Backspace)).is_none());
        assert_eq!(watcher.line(), "ls -l");
    }

    /// The post-turn invariant (DC-032 family): after a line was submitted,
    /// a key that degrades the mirror, and a turn commit that leaves the shell
    /// at a fresh prompt, the *first* next submitted line must hit the
    /// builtin path. Without the re-arm the `:settings` would leak to bash.
    #[test]
    fn after_a_disarm_and_a_turn_commit_the_next_builtin_intercepts() {
        let mut watcher = LineWatcher::new();
        // The user submits an ordinary phrase (the 404/turn trigger).
        type_str(&mut watcher, "what is my current folder");
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(
            watcher.take_submitted_line().map(|sub| sub.line),
            Some("what is my current folder".to_owned())
        );
        // A key that reached the mirror while the turn/choice was up (an Esc
        // to stop the run, a Ctrl+C, an arrow) degrades it to Stale.
        assert!(watcher.observe(&press(KeyCode::Esc)).is_none());
        assert_eq!(watcher.confidence(), Some(Confidence::Stale));
        // The commit knows the shell is at an empty fresh prompt and re-arms.
        watcher.rearm_at_prompt();
        assert!(watcher.armed());
        assert_eq!(watcher.confidence(), Some(Confidence::Exact));
        assert_eq!(watcher.line(), "");
        // The next line is a built-in: it is intercepted like any other.
        type_str(&mut watcher, ":settings");
        assert_eq!(
            watcher.observe(&press(KeyCode::Enter)),
            Some(Builtin::Settings)
        );
    }

    #[test]
    fn disarm_forgets_the_line_and_the_pending_submission() {
        // Task 057: an app taking the alternate screen must not leave a
        // half-typed shell line, or a just-submitted one, alive in the
        // mirror — app keys are not shell input.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "rm -rf build");
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(
            watcher.take_submitted_line().map(|sub| sub.line),
            Some("rm -rf build".to_owned())
        );
        type_str(&mut watcher, "half typed");
        watcher.disarm();
        assert!(!watcher.armed());
        assert_eq!(watcher.line(), "");
        // Nothing is reported as submitted while disarmed.
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(watcher.take_submitted_line(), None);
    }

    /// Regression (task 098): a line typed while a foreground program owns
    /// the tty must never be reported as a submitted shell line. The app
    /// disarms the mirror for the whole life of such a program (its key
    /// handler is a passthrough), so this is the guarantee the fix relies on:
    /// an `scp` password line is disarmed input, never a submitted line.
    #[test]
    fn a_password_typed_while_a_program_owns_the_tty_is_never_submitted() {
        let mut watcher = LineWatcher::new();
        watcher.disarm();
        type_str(&mut watcher, "hunter2");
        assert_eq!(watcher.line(), "", "a disarmed mirror keeps no line");
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(watcher.take_submitted_line(), None);
    }

    #[test]
    fn release_events_are_ignored() {
        let mut watcher = LineWatcher::new();
        let mut event = press(KeyCode::Char(':'));
        event.kind = KeyEventKind::Release;
        assert!(watcher.observe(&event).is_none());
        assert_eq!(watcher.line, "");
    }

    #[test]
    fn a_pasted_line_is_mirrored_and_routed() {
        // Task 064: a bracketed paste must extend the mirror so the pre-shell
        // intent routing sees the whole line on Enter, not just its first
        // word.
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "can ");
        watcher.observe_paste("you read README.md");
        assert_eq!(watcher.line(), "can you read README.md");
        assert!(watcher.armed());
        // Enter reports the whole pasted line, not a fragment.
        assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
        assert_eq!(
            watcher.take_submitted_line().map(|sub| sub.line),
            Some("can you read README.md".to_owned())
        );
    }

    #[test]
    fn a_paste_into_an_armed_mirror_appends() {
        let mut watcher = LineWatcher::new();
        watcher.observe_paste("ls -la");
        assert_eq!(watcher.line(), "ls -la");
        assert!(watcher.armed());
    }

    #[test]
    fn a_paste_with_a_line_break_disarms() {
        // readline would run each line of a multi-line paste: the mirror
        // cannot track it and must not falsely fire.
        for text in ["a\nb", "a\rb", "a\tb", "a\u{7}b"] {
            let mut watcher = LineWatcher::new();
            watcher.observe_paste("prefix ");
            watcher.observe_paste(text);
            assert!(!watcher.armed(), "{text:?} must disarm");
            assert_eq!(watcher.line(), "");
            // A disarmed mirror reports nothing on the next Enter.
            assert!(watcher.observe(&press(KeyCode::Enter)).is_none());
            assert_eq!(watcher.take_submitted_line(), None);
        }
    }

    #[test]
    fn a_paste_into_a_disarmed_mirror_stays_disarmed() {
        let mut watcher = LineWatcher::new();
        watcher.disarm();
        assert!(!watcher.armed());
        watcher.observe_paste(":settings");
        assert!(!watcher.armed());
        assert_eq!(watcher.line(), "");
    }

    #[test]
    fn a_paste_into_a_stale_mirror_appends_at_the_cursor() {
        // Task 107: a Stale mirror keeps the best-known text and still
        // accepts a paste (best effort).
        let mut watcher = LineWatcher::new();
        type_str(&mut watcher, "ls");
        assert!(watcher.observe(&press(KeyCode::Tab)).is_none());
        assert_eq!(watcher.confidence(), Some(Confidence::Stale));
        watcher.observe_paste(" -la");
        assert_eq!(watcher.line(), "ls -la");
        assert_eq!(watcher.confidence(), Some(Confidence::Stale));
    }
}
