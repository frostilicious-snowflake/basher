//! Ghost text: natural-language → shell-command suggestion (task 018).
//!
//! This module holds the *pure* half of the ghost-text feature: the trigger
//! heuristic (does the typed line look like natural language?), the ghost
//! lifecycle (idle → pending → ready), the generation counter that cancels
//! in-flight results, the acceptance byte computation, and the per-prefix
//! suggestion cache. No I/O lives here — the app layer owns the model call,
//! the background thread, and the rendering.
//!
//! The trigger + suggestion pipeline is deliberately kept behind these small
//! types so a local memory layer (task 023) can later inject suggestions
//! without rewiring the app.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
#[cfg(windows)]
use std::path::Path;

/// The suggestion thread's result (task 018; widened by task 028): a
/// model translation, a validated memory hit (`stale` = the drift guard
/// flagged the pair), or a memory miss (the caller falls through to the
/// cache and the model).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhostPayload {
    /// A model translation (to be sanitized).
    Model(String),
    /// A validated remembered pair.
    Memory { command: String, stale: bool },
    /// The drift guard found no usable memory hit.
    MemoryMiss,
}

/// A suggestion is only requested this long after the last keystroke.
pub const GHOST_DEBOUNCE_MS: u64 = 350;
/// A line shorter than this (in characters) never triggers a suggestion.
pub const GHOST_MIN_LEN: usize = 4;
/// Suggestions longer than this (in characters) are dropped.
pub const GHOST_MAX_LEN: usize = 400;
/// The per-prefix suggestion cache holds at most this many entries.
pub const GHOST_CACHE_CAP: usize = 16;

/// Ctrl+U (readline KILL_LINE): erase the current line.
pub const KILL_LINE: &[u8] = &[0x15];

/// Shell builtins that are not on the PATH: a line starting with one of
/// these is a command, not natural language.
pub const SHELL_BUILTINS: [&str; 20] = [
    "cd", "pwd", "exit", "source", "set", "unset", "export", "alias", "unalias", "history", "kill",
    "jobs", "fg", "bg", "true", "false", "type", "which", "read", "eval",
];

/// The system prompt for the ghost translation call, for a POSIX shell.
///
/// This is the prompt off Windows — [`system_prompt`] borrows it verbatim. On
/// Windows it does not exist: the shell that will run the suggestion is
/// PowerShell, so the prompt names that instead (task 123). The suggestion is not
/// merely displayed, it is written into the PTY and executed by the user's shell,
/// so describing it as "a POSIX shell" would be wrong in the one place the model
/// is told what to write.
#[cfg(not(windows))]
pub const GHOST_SYSTEM_PROMPT: &str = "Translate the user's request into a single shell command \
for a POSIX shell. Reply with ONLY the command, no prose, no explanation, no quotes.";

/// The ghost call's system prompt: the same request, for the shell the suggested
/// command will actually run in.
///
/// The acceptance path decides the dialect: an accepted suggestion is written to
/// the PTY as readline's kill-line plus the command (`history::insert_bytes`,
/// task 018), so it runs in the **user's** shell — [`crate::terminal::pty::shell`],
/// which is PowerShell on Windows. Nothing about it goes through the sidecar or
/// `cmd.exe`, so "POSIX shell" was wrong there and `cmd.exe` would be too.
///
/// Borrowed off Windows, so the POSIX wording is byte-identical to what this
/// feature shipped with.
#[must_use]
pub fn system_prompt() -> Cow<'static, str> {
    #[cfg(windows)]
    {
        Cow::Owned(format!(
            "Translate the user's request into a single command for {}, the shell it will run in. \
             Reply with ONLY the command, no prose, no explanation, no quotes.",
            dialect_name(&crate::terminal::pty::shell())
        ))
    }
    #[cfg(not(windows))]
    {
        Cow::Borrowed(GHOST_SYSTEM_PROMPT)
    }
}

/// The name the ghost prompt uses for a resolved Windows shell (task 123).
///
/// Match on the file stem, the way the spawn profile resolves the shell, so the
/// prompt stays honest whichever shell this machine has: PowerShell 7 (`pwsh`),
/// Windows PowerShell (`powershell`) or the `cmd.exe` fallback.
#[cfg(windows)]
fn dialect_name(program: &str) -> &'static str {
    let stem = Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match stem.as_str() {
        "pwsh" | "powershell" => "PowerShell",
        "cmd" => "cmd.exe, the Windows command prompt",
        _ => "the Windows shell",
    }
}

/// The first whitespace-separated token of `line`, ignoring leading
/// whitespace (empty for a blank line).
#[must_use]
pub fn first_token(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or("")
}

/// Whether `line` looks like natural language rather than a shell command:
/// at least [`GHOST_MIN_LEN`] characters, and its first token is neither a
/// known executable (from the PATH name set), a shell builtin, nor — on
/// Windows — a PowerShell cmdlet (task 123: a typed cmdlet is a command the user
/// means to run, not a request to translate), nor a path-shaped invocation
/// (`./deploy.sh`, `/usr/local/bin/x`, `~/bin/x`; task 159, DC-112: the router
/// already routes those to the shell, so no translation may be suggested).
#[must_use]
pub fn should_request(line: &str, commands: &HashSet<String>) -> bool {
    if line.chars().count() < GHOST_MIN_LEN || first_token(line).is_empty() {
        return false;
    }
    let token = first_token(line);
    !commands.contains(token)
        && !SHELL_BUILTINS.contains(&token)
        && !crate::input::intent::is_powershell_cmdlet(token)
        && !crate::input::intent::looks_like_a_path(token)
}

/// The file names of every entry in the directories of the given `PATH`
/// variable. Unreadable directories are skipped silently.
///
/// Portable: pure directory reads, no OS-specific calls — the same walk
/// works on Linux, macOS, and (via the ConPTY path later) Windows.
#[must_use]
pub fn path_executable_names(path_var: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    names
}

/// The lifecycle of one ghost suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhostState {
    /// No suggestion.
    Idle,
    /// A translation is in flight.
    Pending,
    /// A suggestion is ready to display and accept.
    Ready { suggestion: String },
}

/// The ghost state machine. A monotonically increasing generation cancels
/// in-flight results: any result carrying a stale generation is dropped, so
/// a fresh keystroke can never resurrect an old suggestion.
#[derive(Debug)]
pub struct Ghost {
    state: GhostState,
    generation: u64,
}

impl Default for Ghost {
    fn default() -> Self {
        Self {
            state: GhostState::Idle,
            generation: 0,
        }
    }
}

impl Ghost {
    /// A fresh, idle ghost.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The current generation; a result is only valid for this one.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// A translation is in flight.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        matches!(self.state, GhostState::Pending)
    }

    /// A suggestion is ready to display and accept.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        matches!(self.state, GhostState::Ready { .. })
    }

    /// The ready suggestion, if any.
    #[must_use]
    pub fn suggestion(&self) -> Option<&str> {
        match &self.state {
            GhostState::Ready { suggestion } => Some(suggestion),
            _ => None,
        }
    }

    /// A new keystroke: cancel the in-flight request (bump the generation)
    /// and dismiss a ready suggestion.
    pub fn on_new_input(&mut self) {
        self.generation += 1;
        self.state = GhostState::Idle;
    }

    /// A translation request has just been issued.
    pub fn begin(&mut self) {
        self.state = GhostState::Pending;
    }

    /// A translation result arrived. It is accepted only if the generation
    /// is still current and the suggestion is non-empty. Returns whether
    /// the ghost became ready.
    pub fn on_result(&mut self, generation: u64, suggestion: &str) -> bool {
        if generation != self.generation || suggestion.is_empty() || self.is_ready() {
            return false;
        }
        self.state = GhostState::Ready {
            suggestion: suggestion.to_owned(),
        };
        true
    }

    /// Dismiss (e.g. Esc) without invalidating the in-flight generation.
    pub fn dismiss(&mut self) {
        self.state = GhostState::Idle;
    }

    /// Abort (turn start, AI-mode toggle): cancel in-flight and dismiss.
    pub fn abort(&mut self) {
        self.generation += 1;
        self.state = GhostState::Idle;
    }

    /// Accept a ready suggestion.
    ///
    /// Returns the new full line and the bytes that must be written to the
    /// PTY (see [`accept_bytes`]), and clears the ghost. Returns `None` when
    /// there is no suggestion, or when it is identical to the typed line
    /// (nothing to write; the ghost is cleared either way).
    pub fn take_accept(&mut self, typed: &str) -> Option<(String, Vec<u8>)> {
        let suggestion = self.suggestion()?.to_owned();
        let bytes = accept_bytes(typed, &suggestion);
        self.state = GhostState::Idle;
        if bytes.is_empty() {
            None
        } else {
            Some((suggestion, bytes))
        }
    }
}

/// The bytes that turn the typed line into the suggestion in the shell's
/// line editor: if the suggestion *extends* the typed text, only the
/// remaining suffix (readline already holds the typed part); otherwise
/// Ctrl+U (KILL_LINE) to erase the line, followed by the full suggestion.
///
/// Acceptance therefore writes *real* bytes to the PTY; dismissal writes
/// nothing.
#[must_use]
pub fn accept_bytes(typed: &str, suggestion: &str) -> Vec<u8> {
    if !typed.is_empty() && suggestion.starts_with(typed) {
        // `typed` is a prefix, so `typed.len()` is a char boundary.
        return suggestion.as_bytes()[typed.len()..].to_vec();
    }
    let mut bytes = KILL_LINE.to_vec();
    bytes.extend_from_slice(suggestion.as_bytes());
    bytes
}

/// The ghost text painted after the cursor: the suffix when the suggestion
/// extends the typed line, otherwise a leading space + the full suggestion
/// (the space separates it from the typed text on the row).
#[must_use]
pub fn ghost_text(typed: &str, suggestion: &str) -> String {
    if !typed.is_empty() && suggestion.starts_with(typed) {
        suggestion[typed.len()..].to_owned()
    } else {
        format!(" {suggestion}")
    }
}

/// Clean a model reply into a suggestion: first line only, trimmed,
/// surrounding matching quotes stripped, capped at [`GHOST_MAX_LEN`]
/// characters.
#[must_use]
pub fn sanitize_suggestion(raw: &str) -> String {
    let first = raw.lines().next().unwrap_or("").trim().to_owned();
    strip_matching_quotes(&first)
        .chars()
        .take(GHOST_MAX_LEN)
        .collect()
}

/// Strip one pair of matching surrounding quotes (`'…'` or `"…"`).
fn strip_matching_quotes(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let (open, close) = (bytes[0], bytes[bytes.len() - 1]);
        if (open == b'\'' && close == b'\'') || (open == b'"' && close == b'"') {
            return s[1..bytes.len() - 1].trim().to_owned();
        }
    }
    s.to_owned()
}

/// A small LRU cache of suggested commands per buffer prefix.
#[derive(Debug, Default)]
pub struct SuggestionCache {
    map: HashMap<String, String>,
    order: Vec<String>,
}

impl SuggestionCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The suggestion cached for `prefix`, if any (the hit becomes the most
    /// recent entry).
    #[must_use]
    pub fn get(&mut self, prefix: &str) -> Option<&str> {
        if self.map.contains_key(prefix) {
            if let Some(pos) = self.order.iter().position(|k| k == prefix) {
                self.order.remove(pos);
                self.order.push(prefix.to_owned());
            }
        }
        self.map.get(prefix).map(String::as_str)
    }

    /// Store a suggestion for `prefix`, evicting the least recent entry once
    /// the cache exceeds [`GHOST_CACHE_CAP`].
    pub fn insert(&mut self, prefix: impl Into<String>, suggestion: impl Into<String>) {
        let (key, value) = (prefix.into(), suggestion.into());
        if self.map.insert(key.clone(), value).is_none() {
            self.order.push(key.clone());
        }
        while self.order.len() > GHOST_CACHE_CAP {
            match self.order.first().cloned() {
                Some(old) => {
                    self.order.remove(0);
                    self.map.remove(&old);
                }
                None => break,
            }
        }
    }
}

/// The ghost guards (task requirement 4): a suggestion is allowed only when
/// AI is enabled, the `ui.ghost` switch is on, no turn is running, AI mode is
/// off, and no modal or choice is open.
#[must_use]
pub fn allowed(
    ai_enabled: bool,
    ghost_enabled: bool,
    turn_running: bool,
    ai_mode: bool,
    modal_open: bool,
) -> bool {
    ai_enabled && ghost_enabled && !turn_running && !ai_mode && !modal_open
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().copied().map(String::from).collect()
    }

    // --- trigger ---------------------------------------------------------

    #[test]
    fn a_path_command_first_token_is_not_natural_language() {
        let commands = set(&["ls", "cat", "git", "python"]);
        assert!(!should_request("ls -la", &commands));
        assert!(!should_request("cat foo.txt", &commands));
        assert!(!should_request("git status", &commands));
    }

    #[test]
    fn a_shell_builtin_first_token_is_not_natural_language() {
        let commands = set(&[]);
        assert!(!should_request("cd /tmp", &commands));
        assert!(!should_request("exit now", &commands));
        assert!(!should_request("export A=1", &commands));
    }

    /// Task 159 (DC-112): a path-shaped invocation is a command, not natural
    /// language — the router already routes it to the shell
    /// (`intent::looks_like_a_path`), so the ghost must never suggest a
    /// translation for it. Sharing the predicate keeps the router, the ghost
    /// and the anchor's "is this a command?" answer in agreement.
    #[test]
    fn a_path_shaped_first_token_is_not_natural_language() {
        let commands = set(&[]);
        assert!(!should_request("./scr", &commands));
        assert!(!should_request("./deploy.sh", &commands));
        assert!(!should_request("/usr/local/bin/x", &commands));
        assert!(!should_request("~/bin/x", &commands));
        assert!(!should_request("../x", &commands));
        // Plain prose is still a request.
        assert!(should_request("what is the thing", &commands));
    }

    /// Task 123: on Windows a typed PowerShell cmdlet is a command the user
    /// means to run, so no translation is ever requested for it. Off Windows the
    /// same line is still natural language to this heuristic — the list does not
    /// exist there, which is what keeps unix behaviour identical.
    #[test]
    fn a_powershell_cmdlet_first_token_is_not_natural_language() {
        let commands = set(&[]);
        #[cfg(windows)]
        {
            assert!(!should_request("Set-Alias ll ls", &commands));
            assert!(!should_request("Get-ChildItem -Recurse", &commands));
            assert!(!should_request("gci .", &commands));
        }
        #[cfg(not(windows))]
        {
            assert!(should_request("Set-Alias ll ls", &commands));
            assert!(should_request("gci .", &commands));
        }
    }

    /// Task 123 requirement 2: the prompt names the shell the suggestion will run
    /// in. An accepted suggestion is written into the PTY, so that shell is the
    /// user's (PowerShell on Windows) — never the sidecar's `cmd.exe`.
    #[test]
    fn the_ghost_prompt_names_the_shell_that_will_run_the_suggestion() {
        let prompt = system_prompt();
        #[cfg(windows)]
        {
            let dialect = dialect_name(&crate::terminal::pty::shell());
            assert!(prompt.contains(dialect), "{prompt} should name {dialect}");
            assert!(!prompt.contains("POSIX"), "{prompt} is not a POSIX shell");
        }
        #[cfg(not(windows))]
        {
            assert_eq!(prompt, GHOST_SYSTEM_PROMPT);
            assert!(prompt.contains("POSIX shell"));
        }
    }

    /// The dialect name only has to be right for the shells this seam can
    /// resolve: PowerShell 7, Windows PowerShell, and the `cmd.exe` fallback.
    #[cfg(windows)]
    #[test]
    fn the_dialect_name_maps_the_windows_shells() {
        assert_eq!(
            dialect_name(r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe"),
            "PowerShell"
        );
        assert_eq!(dialect_name("pwsh.exe"), "PowerShell");
        assert_eq!(
            dialect_name("C:\\WINDOWS\\system32\\cmd.exe"),
            "cmd.exe, the Windows command prompt"
        );
        assert_eq!(
            dialect_name("C:\\somewhere\\other.exe"),
            "the Windows shell"
        );
    }

    #[test]
    fn natural_language_triggers() {
        let commands = set(&["ls", "cat"]);
        assert!(should_request("what is this", &commands));
        assert!(should_request("  show me the files", &commands));
        assert!(should_request("find the log file", &commands));
    }

    #[test]
    fn the_length_floor_is_four_characters() {
        let commands = set(&[]);
        assert!(!should_request("abc", &commands));
        assert!(should_request("abcd", &commands));
        assert!(!should_request("   ", &commands));
        assert!(!should_request("", &commands));
    }

    #[test]
    fn first_token_skips_leading_whitespace() {
        assert_eq!(first_token("   ls -la"), "ls");
        assert_eq!(first_token(""), "");
        assert_eq!(first_token("   "), "");
    }

    #[test]
    fn path_executable_names_walks_the_dirs_and_skips_errors() {
        let dir = std::env::temp_dir().join(format!("basher-ghost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("alpha");
        let b = dir.join("beta");
        std::fs::write(&a, b"").unwrap();
        std::fs::write(&b, b"").unwrap();
        let path = format!(
            "{}/missing:{}:{}",
            dir.display(),
            dir.display(),
            dir.display()
        );
        let names = path_executable_names(&path);
        assert_eq!(names, set(&["alpha", "beta"]));
        // Duplicates across dirs collapse; the empty entry is skipped.
        assert_eq!(
            path_executable_names(&format!("{}::{}", dir.display(), dir.display())),
            set(&["alpha", "beta"])
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    // --- acceptance bytes ------------------------------------------------

    #[test]
    fn acceptance_writes_only_the_suffix_when_the_suggestion_extends() {
        // "ls -" is already in the shell; only "la" completes it.
        assert_eq!(accept_bytes("ls -", "ls -la"), b"la".to_vec());
        assert_eq!(accept_bytes("pwd", "pwd"), b"".to_vec());
    }

    #[test]
    fn acceptance_sends_kill_line_then_the_full_suggestion_elsewise() {
        assert_eq!(
            accept_bytes("what is this", "ls -la"),
            vec![0x15, b'l', b's', b' ', b'-', b'l', b'a']
        );
        // Empty typed line: the kill is a no-op on an empty readline line,
        // followed by the full suggestion.
        assert_eq!(
            accept_bytes("", "ls -la"),
            vec![0x15, b'l', b's', b' ', b'-', b'l', b'a']
        );
    }

    #[test]
    fn ghost_text_is_the_suffix_or_space_prefixed() {
        assert_eq!(ghost_text("ls -", "ls -la"), "la");
        assert_eq!(ghost_text("what is this", "ls -la"), " ls -la");
        assert_eq!(ghost_text("", "pwd"), " pwd");
    }

    // --- sanitize ---------------------------------------------------------

    #[test]
    fn sanitize_takes_the_first_line_and_trims() {
        assert_eq!(sanitize_suggestion("  ls -la\nextra line\n"), "ls -la");
    }

    #[test]
    fn sanitize_strips_matching_surrounding_quotes() {
        assert_eq!(sanitize_suggestion("\"ls -la\""), "ls -la");
        assert_eq!(sanitize_suggestion("'ls -la'"), "ls -la");
        // A single unpaired quote is left alone.
        assert_eq!(sanitize_suggestion("\"ls -la'"), "\"ls -la'");
    }

    #[test]
    fn sanitize_caps_at_max_len() {
        let long = "a".repeat(GHOST_MAX_LEN + 50);
        let out = sanitize_suggestion(&long);
        assert_eq!(out.chars().count(), GHOST_MAX_LEN);
    }

    // --- ghost state machine ----------------------------------------------

    #[test]
    fn a_stale_generation_is_ignored() {
        let mut ghost = Ghost::new();
        ghost.begin();
        let stale = ghost.generation();
        ghost.on_new_input(); // bump: the in-flight result becomes stale
        assert!(!ghost.on_result(stale, "ls -la"));
        assert!(!ghost.is_ready());
    }

    #[test]
    fn a_result_for_the_current_generation_is_accepted() {
        let mut ghost = Ghost::new();
        ghost.begin();
        assert!(ghost.on_result(ghost.generation(), "ls -la"));
        assert!(ghost.is_ready());
        assert_eq!(ghost.suggestion(), Some("ls -la"));
    }

    #[test]
    fn a_new_keystroke_cancels_an_in_flight_result() {
        let mut ghost = Ghost::new();
        ghost.begin();
        let stale = ghost.generation();
        ghost.on_new_input();
        assert!(stale != ghost.generation());
        assert!(!ghost.is_pending());
        // The in-flight result now arrives with the old generation: dropped.
        assert!(!ghost.on_result(stale, "ls -la"));
        assert!(!ghost.is_ready());
    }

    #[test]
    fn a_new_keystroke_dismisses_a_ready_suggestion() {
        let mut ghost = Ghost::new();
        ghost.begin();
        ghost.on_result(0, "ls -la");
        assert!(ghost.is_ready());
        ghost.on_new_input();
        assert!(!ghost.is_ready());
        assert_eq!(ghost.suggestion(), None);
    }

    #[test]
    fn an_empty_result_is_rejected() {
        let mut ghost = Ghost::new();
        ghost.begin();
        assert!(!ghost.on_result(0, ""));
        assert!(!ghost.is_ready());
    }

    #[test]
    fn dismiss_and_abort_clear_the_ghost() {
        let mut ghost = Ghost::new();
        ghost.begin();
        let gen = ghost.generation();
        ghost.dismiss();
        assert!(!ghost.is_pending());
        // dismiss does not bump the generation: the in-flight result is
        // still addressable.
        assert!(ghost.on_result(gen, "pwd"));

        ghost.abort();
        assert!(ghost.generation() > gen);
        assert!(!ghost.is_ready());
        assert!(!ghost.on_result(gen, "ls -la"));
    }

    #[test]
    fn take_accept_returns_the_line_and_the_bytes_and_clears() {
        let mut ghost = Ghost::new();
        ghost.begin();
        ghost.on_result(0, "ls -la");
        assert_eq!(
            ghost.take_accept("ls -"),
            Some(("ls -la".to_owned(), b"la".to_vec()))
        );
        assert!(!ghost.is_ready());
        assert_eq!(ghost.take_accept("ls -"), None);
    }

    #[test]
    fn take_accept_on_the_ctrl_u_path_returns_the_full_suggestion() {
        let mut ghost = Ghost::new();
        ghost.begin();
        ghost.on_result(0, "ls -la");
        assert_eq!(
            ghost.take_accept("what is this"),
            Some((
                "ls -la".to_owned(),
                vec![0x15, b'l', b's', b' ', b'-', b'l', b'a']
            ))
        );
    }

    #[test]
    fn take_accept_of_an_identical_suggestion_is_none() {
        let mut ghost = Ghost::new();
        ghost.begin();
        ghost.on_result(0, "pwd");
        assert_eq!(ghost.take_accept("pwd"), None);
        assert!(!ghost.is_ready()); // cleared
    }

    // --- cache --------------------------------------------------------------

    #[test]
    fn the_cache_hits_and_evicts_the_least_recent() {
        let mut cache = SuggestionCache::new();
        cache.insert("a", "ls -la");
        cache.insert("b", "pwd");
        assert_eq!(cache.get("a"), Some("ls -la")); // touch "a"
        cache.insert("c", "echo hi");
        // 14 more entries push the total past the cap: "b" (least recent)
        // is evicted, "a" and "c" survive.
        for i in 0..14 {
            cache.insert(format!("x{i}"), "true");
        }
        assert_eq!(cache.get("b"), None); // evicted
        assert_eq!(cache.get("a"), Some("ls -la")); // retained
        assert_eq!(cache.get("c"), Some("echo hi"));
    }

    // --- guards ---------------------------------------------------------------

    #[test]
    fn the_guard_truth_table() {
        assert!(allowed(true, true, false, false, false));
        assert!(!allowed(false, true, false, false, false)); // AI off
        assert!(!allowed(true, false, false, false, false)); // ui.ghost off
        assert!(!allowed(true, true, true, false, false)); // turn running
        assert!(!allowed(true, true, false, true, false)); // AI mode
        assert!(!allowed(true, true, false, false, true)); // modal open
    }
}
