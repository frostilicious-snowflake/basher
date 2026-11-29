//! The built-in `:`-command dispatch and its handlers (task 150): the
//! `Basher`/palette actions that run in-process instead of the shell
//! (DC-011). The dispatch table and its direct targets live here —
//! `apply_builtin`, `run_builtin`, and the `open_*`/toggle handlers they
//! call — kept `App`-coupled as one inherent `impl App` block.

use std::time::Instant;

use super::{
    truncate_line, App, HistoryView, InfoView, PaneFocus, PromptCapture, ResumeView, UndoView,
    COMPRESS_KEEP_TURNS, KILL_LINE, UNDO_LIST_LIMIT,
};
use crate::ai::explain::format_explain_input;
use crate::ai::session::{AiAvailability, PendingLine};
use crate::ai::trust::TrustRules;
use crate::config::Config;
use crate::error::AppError;
use crate::hud::strip::NoticeKind;
use crate::input::{self, builtins};
use crate::settings;

impl App {
    /// Dispatch one built-in and fold its one-bit "leave" outcome into
    /// `quit_requested` (task 112): AI mode, the human lane and the palette
    /// all end here, so the unknown-name notice cannot drift between them.
    pub(crate) fn apply_builtin(&mut self, builtin: builtins::Builtin) {
        match builtin {
            builtins::Builtin::Unknown(name) => {
                self.notice = Some((
                    NoticeKind::Error,
                    crate::i18n::ta(
                        "app-unknown-built-in-command-name-press-f1-2",
                        &[("name", format!("{name}"))],
                    ),
                    Instant::now(),
                ));
                self.dirty = true;
            }
            builtin => {
                if self.run_builtin(builtin) {
                    // The built-in asked to leave (the settings panel's quit):
                    // the event loop takes the teardown.
                    self.quit_requested = true;
                }
            }
        }
    }

    /// Run a built-in `:`-command (task 046). One dispatch serves both
    /// input paths: the shell prompt (a `:`-line intercepted by
    /// `LineWatcher`, DC-011) and AI mode (where the line would otherwise be
    /// sent to the model as chat). Returns `true` when the caller must leave
    /// the event loop to re-enter a modal (the settings panel).
    pub(crate) fn run_builtin(&mut self, builtin: builtins::Builtin) -> bool {
        match builtin {
            builtins::Builtin::Settings => {
                // The shared `:settings` path (also the
                // Settings segment / Alt+S).
                if self.open_settings() {
                    // The caller performs the teardown.
                    return true;
                }
            }
            builtins::Builtin::ReadOnly => {
                // The shared `:ro` path (also the RO
                // segment / Alt+R).
                self.toggle_read_only();
            }
            builtins::Builtin::Skills => {
                // Human inspection only (DC-023): a listing, never an
                // invocation. A small directory read, only when the user asks.
                // BR-017: the listing is a scrollable reply overlay, not a
                // one-line notice that vanishes.
                let loaded = crate::skills::load_current();
                self.open_info(crate::skills::render_lines(&loaded.skills));
            }
            builtins::Builtin::Journal => {
                // Journal stats (DC-024): one-line notice —
                // entries, sizes, retention. A small read
                // (file sizes + a line count), only when
                // asked.
                let line = crate::journal::stats_line()
                    .unwrap_or_else(|| crate::i18n::t("app-journal-not-initialized-3").to_owned());
                self.notice = Some((NoticeKind::Info, line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Undo => {
                // The undo list (DC-024): an inline overlay
                // below the shell cursor (the `:settings`
                // pattern — the Enter was already swallowed
                // and the line killed above).
                self.open_undo();
            }
            builtins::Builtin::Explain => {
                // Explain the last output (task 017): the
                // `Ctrl+X` path as a typed command.
                self.explain_last_output();
            }
            builtins::Builtin::Export { clip } => {
                // Transcript export (task 024): a Markdown
                // file in the home directory, or the
                // clipboard through `crate::clipboard`.
                self.export_session(clip);
            }
            builtins::Builtin::Resume => {
                // The session picker (task 020): an inline
                // overlay below the shell cursor (the
                // `:undo` pattern — the Enter was already
                // swallowed and the line killed above).
                self.open_resume();
            }
            builtins::Builtin::Memory { rm } => {
                // NL→command memory (task 023). A deletion is a one-line
                // notice (journaled as a tombstone in memory.jsonl); the bare
                // listing is a scrollable reply overlay (BR-017). The store is
                // two things now (task 054): the input memory (its listing
                // carries a pointer to `:notes`).
                if let Some(target) = rm {
                    let line = match self.memory.remove(&target) {
                        Some(entry) => crate::i18n::ta(
                            "app-memory-removed",
                            &[("arg1", format!("{}", entry.phrase))],
                        ),
                        None => crate::i18n::t("app-memory-no-such-entry").to_owned(),
                    };
                    self.notice = Some((NoticeKind::Info, line, Instant::now()));
                    self.dirty = true;
                } else {
                    self.open_info(self.memory.render_lines());
                }
            }
            builtins::Builtin::Notes { rm } => {
                // AI notes (task 054, DC-049). A small file read, only when
                // the user asks. A removal or the unavailable case is a
                // one-line notice; the bare listing is a scrollable reply
                // overlay (BR-017).
                let notes = crate::notes::load_current();
                if !notes.is_enabled() {
                    self.notice = Some((
                        NoticeKind::Error,
                        crate::i18n::t("app-notes-unavailable-no-config-directory").to_owned(),
                        Instant::now(),
                    ));
                    self.dirty = true;
                } else if let Some(target) = rm {
                    let line = match notes.remove(&target) {
                        Some(note) => crate::i18n::ta(
                            "app-notes-removed",
                            &[
                                ("arg1", format!("{}", note.id)),
                                ("arg2", format!("{}", truncate_line(&note.text, 60))),
                            ],
                        ),
                        None => crate::i18n::ta(
                            "app-notes-no-note-matches-target",
                            &[("target", format!("{target}"))],
                        ),
                    };
                    self.notice = Some((NoticeKind::Info, line, Instant::now()));
                    self.dirty = true;
                } else {
                    self.open_info(crate::notes::render_lines(&notes.entries()));
                }
            }
            builtins::Builtin::Note { text } => {
                // Hand-seeding (`:note <text>`): the same store
                // and validation as the model's `remember`
                // tool, machine-scoped, with the shell's cwd
                // as provenance.
                let cwd = self.pty.cwd();
                let cwd = cwd.as_deref().and_then(std::path::Path::to_str);
                let notes = crate::notes::load_current();
                let line = if text.trim().is_empty() {
                    crate::i18n::t("app-notes-note-text-save-a-fact-by").to_owned()
                } else {
                    let source = crate::notes::NoteSource::human(cwd);
                    match notes.remember(&text, &[], crate::notes::MACHINE_SCOPE, &source) {
                        Ok(outcome) => crate::i18n::ta(
                            "app-notes",
                            &[
                                (
                                    "arg1",
                                    format!(
                                        "{}",
                                        if outcome.created { "saved" } else { "updated" }
                                    ),
                                ),
                                ("arg2", format!("{}", outcome.note.id)),
                                ("arg3", format!("{}", truncate_line(&outcome.note.text, 60))),
                            ],
                        ),
                        Err(err) => crate::i18n::ta("app-notes-err", &[("err", format!("{err}"))]),
                    }
                };
                self.notice = Some((NoticeKind::Info, line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Trust { clear } => {
                // The session's trust rules (task 021): a
                // one-line listing notice, or a clear. The
                // rules live on the turn while one is
                // running, on the sticky session otherwise.
                let line = if clear {
                    match &mut self.turn {
                        Some(turn) => {
                            turn.trust.clear();
                            crate::i18n::t("app-trust-all-rules-cleared").to_owned()
                        }
                        _ => match &mut self.ai {
                            Some(session) => {
                                session.trust.clear();
                                crate::i18n::t("app-trust-all-rules-cleared-2").to_owned()
                            }
                            None => crate::i18n::t("app-trust-no-rules").to_owned(),
                        },
                    }
                } else {
                    let rules = self
                        .turn
                        .as_ref()
                        .map(|t| t.trust.clone())
                        .or_else(|| self.ai.as_ref().map(|s| s.trust.clone()));
                    let policy = self.policy_label();
                    let auto = self.go_mode();
                    rules
                        .map(|r| r.render_report(&policy, auto))
                        .unwrap_or_else(|| TrustRules::new().render_report(&policy, auto))
                };
                self.notice = Some((NoticeKind::Info, line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Go { off } => {
                // AUTO (task 109, DC-096): `:go` enables it behind a
                // confirmation, `:go off` returns to the configured policy.
                if off {
                    self.disable_go();
                } else {
                    self.request_go();
                }
            }
            builtins::Builtin::Afk => {
                // AFK mode (task 025, DC-030): an
                // approval-policy overlay — read-only
                // commands auto-run, mutating ones still
                // ask.
                self.toggle_afk();
            }
            builtins::Builtin::New => {
                // A fresh conversation (task 034, DC-033):
                // the explicit reset — the current one is
                // saved, the AI state is cleared.
                self.start_new_conversation();
            }
            builtins::Builtin::Compress { focus } => {
                // `:compress [focus]` (task 046): compact the
                // conversation now, keeping only the last
                // exchange verbatim.
                self.compress_now(focus);
            }
            builtins::Builtin::Help => {
                // `:help` / `:commands` (task 046): the same list F1 opens.
                self.open_palette();
            }
            builtins::Builtin::Exit => {
                // `:exit` / `:quit` / `:q` (task 084): ask first. The built-in
                // path intercepts the Enter (the shell never sees the line),
                // and the teardown is the same one Ctrl+Q uses — via
                // `quit_requested` when the confirmation is accepted.
                self.confirm_exit(None);
            }
            builtins::Builtin::Kill { target, force } => {
                // `:kill` (task 087): the terminal service's running commands
                // — one line, never a silent no-op.
                let line = self.kill_commands(target.as_deref(), force);
                self.notice = Some((NoticeKind::Info, line, Instant::now()));
                self.dirty = true;
            }
            builtins::Builtin::Copy => {
                // `:copy` (task 088, DC-075): the mouse selection, through the
                // same clipboard seam the drag's release uses. `copy_selection`
                // sets its own notice (including "nothing is selected").
                self.copy_selection();
            }
            builtins::Builtin::Reset => {
                // `:reset` (task 108, DC-093): the `Ctrl+Alt+X` chord as a
                // typed command — the ownership escape out of a program or a
                // stuck full-screen app. It sets its own notice.
                self.reset_terminal();
            }
            builtins::Builtin::Unknown(name) => {
                self.notice = Some((
                    NoticeKind::Error,
                    crate::i18n::ta(
                        "app-unknown-built-in-command-name-try-settings",
                        &[("name", format!("{name}"))],
                    ),
                    Instant::now(),
                ));
                self.dirty = true;
            }
        }
        false
    }

    /// Toggle AI mode (DC-021, the Ctrl+Space path). The echo is event-driven
    /// (task 063), so the caller need not track PTY writes.
    pub(crate) fn toggle_ai_mode(&mut self) -> Result<(), AppError> {
        if self.ai_mode {
            self.ai_mode = false;
            self.editor.clear();
            self.dirty = true;
            return Ok(());
        }
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-ai-is-not-configured").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return Ok(());
        }
        // Clear any half-typed shell line so display and shell agree (the
        // only PTY write AI mode makes).
        self.pty.writer().write(KILL_LINE)?;
        // Re-arm the mirror at that empty line (task 110, DC-095): the shell's
        // line is known-empty, and a mirror still holding the killed line
        // would make the turn's commit look like it erased live text.
        self.watcher.rearm_at_prompt();
        self.ai_mode = true;
        self.editor.clear();
        self.settled_prompt.clear();
        // The toggle writes kill-line, so bash redraws its prompt: recapture
        // from scratch through the stability gate.
        self.prompt_capture = PromptCapture::default();
        self.settled_prompt_frozen_until = None;
        self.notice = Some((
            NoticeKind::Info,
            crate::i18n::t("app-ai-mode-on-type-a-message-for").to_owned(),
            Instant::now(),
        ));
        // AI mode owns the prompt row (task 018): cancel any ghost.
        self.ghost.abort();
        self.ghost_input_at = None;
        self.ghost_pending_at = None;
        self.ghost_remembered = false;
        self.ghost_stale = false;
        self.dirty = true;
        Ok(())
    }

    /// Open the single-page settings panel on the app's terminal (the
    /// `:settings` path, no terminal setup/teardown): prefill from a fresh
    /// config load, falling back to the startup config on error. Returns
    /// `true` when the user asked to quit (Ctrl+Q in the panel).
    pub(crate) fn open_settings(&mut self) -> bool {
        // Task 086 (DC-073): the settings pane takes the whole terminal for as
        // long as it is open, so a running turn would be invisible behind it
        // (its transcript, its strip and its stop affordance). Refuse instead
        // of hiding it; the turn keeps the screen and `Esc` stops it.
        if self.turn.is_some() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-a-turn-is-running-esc-stops-it-2").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return false;
        }
        let prefill = match Config::load() {
            Ok(loaded) => loaded,
            Err(err) => {
                eprintln!("warning: could not reload config for the settings panel: {err}");
                self.config.clone()
            }
        };
        // The Open Terminal row shows "service running" while the sidecar
        // is up.
        let terminal_status = self.sidecar_info.as_ref().map(|info| info.port);
        match settings::run_modal(
            &mut self.terminal,
            &prefill,
            self.read_only,
            self.context_usage,
            terminal_status,
        ) {
            Ok(settings::SettingsOutcome::Saved { config, read_only }) => {
                let saved_ok = config.save().is_ok();
                // Hot-reload (task 026): the saved config becomes the live
                // config — the next turn registers its tools, nothing needs
                // a restart. A disk-save failure still applies the in-memory
                // draft (with a warning) so the app state never lags the
                // user's intent.
                self.apply_config(config);
                // The read-only toggle lives in the panel, not the config
                // file: apply it without clobbering the save notice.
                if read_only != self.read_only {
                    self.read_only = read_only;
                    if let Some(session) = &mut self.ai {
                        session.read_only = self.read_only;
                    }
                }
                if !saved_ok {
                    eprintln!("warning: failed to save config after the settings panel");
                }
            }
            Ok(settings::SettingsOutcome::Cancelled) => {}
            Ok(settings::SettingsOutcome::Quit) => {
                self.dirty = true;
                return true;
            }
            Err(err) => {
                eprintln!("warning: settings panel failed: {err}");
            }
        }
        self.dirty = true;
        false
    }

    /// Toggle read-only mode (DC-017, the `:ro` path): applies to new turns
    /// and the current conversation's next turn; a turn already running
    /// keeps the mode it started with.
    pub(crate) fn toggle_read_only(&mut self) {
        self.read_only = !self.read_only;
        if let Some(session) = &mut self.ai {
            session.read_only = self.read_only;
        }
        self.notice = Some((
            NoticeKind::Warn,
            crate::i18n::ta(
                "app-read-only-mode",
                &[(
                    "arg1",
                    format!("{}", if self.read_only { "on" } else { "off" }),
                )],
            ),
            Instant::now(),
        ));
        self.dirty = true;
    }

    /// Open the undo list (`:undo`, DC-024): the recent destructive ops
    /// from the journal, newest first. The previous op's post-command
    /// fingerprint is taken first (task 029) — opening the list is one of
    /// the observation points, and the restore guard needs it. A notice
    /// for the degenerate cases (no journal, nothing undoable).
    fn open_undo(&mut self) {
        // A turn owns the overlay (task 112): the lane can now reach `:undo`
        // mid-turn, but the list would fight the live transcript for the same
        // rows — say so instead, exactly as `:resume` does.
        if self.turn.is_some() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-a-turn-is-running-undo-is-unavailable").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let Some(journal) = crate::journal::get() else {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-journal-not-initialized-nothing-to-undo").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        // Task 029: the previous op has finished by the time the list
        // opens; hash its tracked files so the guard can compare.
        crate::journal::fingerprint_previous();
        let records = crate::journal::restore::load_records(journal.journal_dir());
        let ops = crate::journal::restore::build_ops(&records, UNDO_LIST_LIMIT);
        if ops.is_empty() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-no-undoable-operations-in-the-journal").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.undo_view = Some(UndoView {
            ops,
            selected: 0,
            preview: None,
            warning: None,
            error: None,
        });
        self.dirty = true;
    }

    /// Open the fuzzy history picker (`Ctrl+R`, task 019): the journal's
    /// entries (all sessions, newest first), exit marks for AI-run commands
    /// from the persisted conversations. A notice for the degenerate case
    /// (no journal). The picker reads the file on open — it is pruned at
    /// startup (DC-024) and re-opened per keystroke is wasteful.
    pub(crate) fn open_history(&mut self) {
        let Some(journal) = crate::journal::get() else {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-journal-not-initialized-no-history").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        let all = crate::history::load(
            journal.journal_dir(),
            crate::ai::persistence::sessions_dir().as_deref(),
        );
        let session = journal.session().to_owned();
        let cwd = self.strip_cwd.as_ref().map(|p| p.display().to_string());
        let mut view = HistoryView {
            all,
            entries: Vec::new(),
            query: String::new(),
            scope: crate::history::Scope::Global,
            selected: 0,
        };
        view.refilter(cwd.as_deref(), &session);
        self.history_view = Some(view);
        self.dirty = true;
    }

    /// Open the session picker (`:resume`, task 020): the saved
    /// conversations, newest (file mtime) first. Refused while a turn runs
    /// (the builtin guard convention — the conversation state is then
    /// mid-flight on the agent thread), with a notice for the degenerate
    /// cases (no config dir, no saved sessions).
    fn open_resume(&mut self) {
        if self.turn.is_some() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-a-turn-is-running-resume-is-unavailable").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let Some(dir) = crate::ai::persistence::sessions_dir() else {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-no-config-directory-no-saved-sessions").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };
        let all = crate::ai::persistence::list_sessions(&dir);
        if all.is_empty() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-no-saved-sessions-yet").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.resume_view = Some(ResumeView {
            all,
            entries: Vec::new(),
            query: String::new(),
            selected: 0,
        });
        self.refilter_resume();
    }

    /// Toggle AFK mode (task 025, DC-030) via `:afk`.    ///
    /// AFK is an approval-policy overlay: while it is on, read-only commands
    /// auto-run and every other command is gated (the trust prefixes still
    /// auto-approve; the hard-deny set always asks). It never changes the
    /// conversation's semantics (DC-021), never overrides read-only mode
    /// (DC-017), and never touches the AI-off shell path.
    ///
    /// Semantics:
    /// - AI disabled → a notice, the flag is untouched.
    /// - A running turn owns the flag: `:afk` mid-turn is refused — the
    ///   turn's end (natural, Esc, or error) always exits AFK, so Esc is
    ///   the early-exit path.
    /// - Toggling opens (or closes) an AFK window on the sticky session;
    ///   with no conversation the flag is armed and inert until the first
    ///   turn starts (the window then opens at turn start).
    fn toggle_afk(&mut self) {
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-ai-is-not-configured-afk-needs-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.turn.is_some() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-afk-rides-the-running-turn-press-esc").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        self.afk = !self.afk;
        if let Some(session) = &mut self.ai {
            session.afk = self.afk;
            if self.afk {
                session.afk_windows.push(crate::ai::session::AfkWindow {
                    entered: now,
                    exited: None,
                });
            } else if let Some(open) = session
                .afk_windows
                .iter_mut()
                .rev()
                .find(|window| window.exited.is_none())
            {
                open.exited = Some(now);
            }
        }
        self.notice = Some((
            NoticeKind::Info,
            if self.afk {
                crate::i18n::t("app-afk-on-read-only-commands-auto-run").to_owned()
            } else {
                crate::i18n::t("app-afk-off").to_owned()
            },
            Instant::now(),
        ));
        self.dirty = true;
    }

    /// Start a fresh conversation (task 034, DC-033) via `:new`: the
    /// explicit reset that replaces the real-command expiry DC-016 had.
    ///
    /// Semantics:
    /// - AI disabled → a notice, nothing to reset.
    /// - A running turn owns the keyboard: `:new` mid-turn is refused —
    ///   Esc stops the turn, then `:new` works.
    /// - With a conversation: it is persisted first (so `:resume` can find
    ///   it), then the sticky session, its context gauge, the pending line,
    ///   and the shell log are cleared — the next turn starts fresh.
    /// - Without one: a notice that there is nothing to clear.
    fn start_new_conversation(&mut self) {
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-ai-is-not-configured-new-needs-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.turn.is_some() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-a-turn-is-running-press-esc-to").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.ai.is_none() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-no-conversation-to-clear-the-next-turn").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.persist_conversation();
        self.ai = None;
        self.context_usage = None;
        self.pending = PendingLine::new();
        self.shell_log.clear();
        self.notice = Some((
            NoticeKind::Info,
            crate::i18n::t("app-new-conversation-started-the-old-one-is").to_owned(),
            Instant::now(),
        ));
        self.dirty = true;
    }

    /// Render the current session as a Markdown transcript (task 024) and
    /// write it to `~/basher-session-<timestamp>.md` (`clip == false`) or
    /// to the clipboard via an OSC 52 escape on the app's own stdout
    /// (`clip == true`). The live conversation is exported when one is
    /// active, otherwise the most recent persisted record; the journal
    /// lines of this launch are interleaved chronologically (with it). The
    /// export never carries privacy-redacted contents (DC-024). The result
    /// is reported as a notice.
    fn export_session(&mut self, clip: bool) {
        let source = match &self.ai {
            Some(session) => Some(crate::export::ExportSource::from_state(
                &session.state,
                &session.started_at,
                &self.config.llm.model,
                session.read_only,
            )),
            None => crate::ai::persistence::sessions_dir()
                .and_then(|dir| crate::ai::persistence::load_latest(&dir))
                .map(|record| crate::export::ExportSource::from_record(&record)),
        };
        let Some(source) = source else {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-no-session-to-export-start-an-ai").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        };

        // The journal of this launch: the human shell lines that interleave
        // with the transcript (empty when journaling is off — the export is
        // then the AI turns only).
        let journal = crate::journal::get()
            .map(|j| j.read_records_for(j.session()))
            .unwrap_or_default();

        let markdown = crate::export::transcript_markdown(&source, &journal);

        if clip {
            self.notice = Some((
                NoticeKind::Info,
                match crate::clipboard::copy(&markdown) {
                    Ok(()) => crate::i18n::ta(
                        "app-exported-line-s-to-the-clipboard",
                        &[("arg1", format!("{}", markdown.lines().count()))],
                    ),
                    Err(err) => err,
                },
                Instant::now(),
            ));
        } else {
            let Some(path) = crate::export::export_path(chrono::Local::now()) else {
                self.notice = Some((
                    NoticeKind::Error,
                    crate::i18n::t("app-export-failed-no-home-directory").to_owned(),
                    Instant::now(),
                ));
                self.dirty = true;
                return;
            };
            self.notice = Some((
                NoticeKind::Info,
                match crate::export::write_file(&path, &markdown) {
                    Ok(()) => crate::i18n::ta(
                        "app-exported-to",
                        &[("arg1", format!("{}", path.display()))],
                    ),
                    Err(err) => {
                        crate::i18n::ta("app-export-failed-err", &[("err", format!("{err}"))])
                    }
                },
                Instant::now(),
            ));
        }
        self.dirty = true;
    }

    /// Ctrl+K (task 022): open the compaction steering prompt
    /// `compact ▸ …`. A running turn owns the keyboard (a no-op); with no
    /// conversation there is nothing to compact (a notice).
    pub(crate) fn open_compaction(&mut self) {
        // A running turn owns the keyboard: a no-op.
        if self.turn.is_some() {
            return;
        }
        if !Self::can_compact(self.ai.is_some(), self.turn.is_some()) {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-no-conversation-to-compact-start-an-ai").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.compact_open = true;
        self.compact_editor.clear();
        self.dirty = true;
    }

    /// `:compress [focus]` (task 046): compact the conversation on demand.
    /// Unlike Ctrl+K this keeps only the last exchange verbatim — the
    /// strongest "replace the context with a summary" form, which is what
    /// `:compress` is for. The full transcript stays in the session's
    /// sidecar, so nothing is lost.
    fn compress_now(&mut self, focus: Option<String>) {
        if self.turn.is_some() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-a-turn-is-running-wait-for-it").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if self.ai.is_none() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-no-conversation-to-compress-start-an-ai").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // A context size is what the engine divides by; without it there is
        // nothing to measure (and the summary call would still cost a call).
        if crate::agent::compaction::auto_threshold(self.config.llm.context_size).is_none() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-compaction-needs-a-context-size-set-one").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.submit_compaction_with(COMPRESS_KEEP_TURNS, focus);
    }

    /// Open the scrollable reply overlay (BR-017) with a `:`-command's listing.
    /// Replaces the one-line notice for `:notes`/`:memory`/`:skills`: the reply
    /// stays until Esc and can be scrolled, so a long listing is readable.
    fn open_info(&mut self, lines: Vec<String>) {
        self.info_view = Some(InfoView {
            text: lines.join("\n"),
            scroll: 0,
        });
        self.dirty = true;
    }

    /// Open the command palette (task 046). A no-op while another modal
    /// picker owns the overlay (they would fight for the same rows).
    pub(crate) fn open_palette(&mut self) {
        if self.history_view.is_some()
            || self.undo_view.is_some()
            || self.resume_view.is_some()
            || self.info_view.is_some()
        {
            return;
        }
        // Task 086 (DC-073): an open approval owns the screen — the palette
        // paints over the transcript's last rows, where the `y/N` gate and its
        // command are drawn, and a hidden gate must never be possible. A turn
        // *without* an approval is fine: the palette opens above it, the turn
        // keeps running, and the strip keeps saying so.
        if self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.approval_pending.is_some())
        {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-answer-the-approval-first-y-n-d-2").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        self.palette = Some(crate::input::palette::Palette::new());
        // Task 089 (DC-076): the palette opens *over* a running turn, so the
        // turn must not vanish from the screen with it. The turn moves to the
        // side panel — opened here, but not focused (the palette owns the
        // keyboard) — and stays there until it finishes (or the user closes
        // the panel, which pops it back inline). A parked panel is not an
        // app's split, so `end_turn` keeps the conversation in it.
        if self.turn.is_some() && !self.panel_open {
            match self.open_panel() {
                Ok(()) => {
                    self.panel_focus = PaneFocus::App;
                    self.notice = Some((
                        NoticeKind::Info,
                        crate::i18n::ta(
                            "app-the-turn-moved-to-the-side-panel",
                            &[("arg1", format!("{}", input::Chord::Panel.label()))],
                        ),
                        Instant::now(),
                    ));
                }
                Err(err) => {
                    eprintln!("warning: could not park the turn in the side panel: {err}");
                }
            }
        }
        self.dirty = true;
    }

    /// Start the "explain the last output" turn (task 017): the rolling
    /// capture (what the user saw — 127 lines excluded), the cwd, and the
    /// last known exit code (127, when the seam knows it) ride along in the
    /// input itself. `Ctrl+X` and `:explain` share this path.
    pub(crate) fn explain_last_output(&mut self) {
        if self.turn.is_some() {
            // A running turn owns the keyboard (the routing gate already
            // excludes this; the guard keeps the method safe standalone and
            // now speaks — the lane can reach `:explain` mid-turn, task 112).
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-a-turn-is-running-esc-stops-it-4").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // Task 057: the rolling capture is a byte stream and cannot represent
        // a cursor-addressed full-screen app. Ctrl+X is unreachable in app
        // mode, but the command palette (the interim `Ctrl+Alt+B` menu) can
        // still select `:explain`; refuse here so no turn can attach the
        // misleading capture.
        if self.app_owns_screen {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-explain-is-unavailable-while-a-full-screen").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        if !AiAvailability::from_config(&self.config).is_enabled() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-ai-is-not-configured-3").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        // BR-023: the block is the **grid** — what the screen actually shows —
        // not a byte-stream capture. The capture kept the shell's raw echo,
        // whose line-editing artifacts (zsh's `s\x08sudo …`, an in-place delete
        // the escape stripper dropped) could tell the model the user ran a
        // command they never ran.
        let lines = crate::ai::screen::snapshot(self.state.term());
        if lines.is_empty() {
            self.notice = Some((
                NoticeKind::Warn,
                crate::i18n::t("app-nothing-to-explain-run-a-command-first").to_owned(),
                Instant::now(),
            ));
            self.dirty = true;
            return;
        }
        let input = format_explain_input(&lines, self.pty.cwd().as_deref(), self.last_exit);
        self.start_turn(input);
    }
}
