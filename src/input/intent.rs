//! Where a typed line goes: the shell, the assistant, or a question
//! (task 051).
//!
//! Until now the rule was "always the shell first": a line was forwarded, bash
//! either ran it or printed `command not found` (which the 127 seam turned
//! into an AI turn). That works, but a phrase costs a round trip through bash
//! and shows a `command not found` line for a moment — and an unterminated
//! quote stops the flow with a question even when the line is obviously prose.
//!
//! The rule now is: look at the line *before* the shell sees it.
//!
//! - the first word is a command (a PATH executable, a shell built-in, the
//!   platform shell's own vocabulary — PowerShell cmdlets and the PowerShell-only
//!   aliases on Windows, held in `POWERSHELL_CMDLETS` below — or a path) →
//!   **shell**;
//! - the first word is not a command and the assistant is on → **assistant**
//!   (no bash round trip, no error line);
//! - the first word *is* a command but the line reads like prose **with
//!   sentence punctuation** (`who wrote this?`, `find out what's wrong!`) →
//!   **assistant**, immediately: a question mark, an exclamation, a comma, an
//!   apostrophe or parentheses are prose signals, never command signals
//!   (DC-068);
//! - the first word *is* a command and the line is a plain run of words with
//!   no sentence punctuation (`vi höll på att gå igenom kodbasen här`) →
//!   **ask**: run it in the shell, or send it to the assistant. `y` sends it
//!   to the assistant; `n`/Enter runs it in the shell — so the behaviour a
//!   command-shaped line had before is one keypress away and never a surprise;
//! - a line with an unterminated quote whose first word is a command (and that
//!   is not prose) → **ask** (DC-020's case: bash would swallow the Enter into
//!   `PS2`);
//! - the assistant is off → **shell**, always (plain terminal behaviour).
//!
//! The module is pure. `is_command` is the caller's knowledge (Basher's PATH
//! index plus the shell built-ins); everything else is lexical, so the whole
//! decision is unit-testable.

/// Why a line is being asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskReason {
    /// The first word is a command, but the line reads like prose.
    Sentence,
    /// The line has an unterminated quote and starts with a command.
    Quote,
    /// The first word is a command and the line is *spacey* enough to be a
    /// sentence with a file name or an odd word in it (task 093, DC-080):
    /// `du kan läsa README.md åt mig och sammanfatta` is prose whose first word
    /// happens to be the `du` command.
    Prose,
    /// The typed line could not be read back from the terminal at a stale
    /// Enter (task 107, DC-092): the mirror lost track of it and the grid rows
    /// did not agree, so Basher asks instead of forwarding it blind.
    Unsure,
}

/// Where a submitted line should go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The real shell.
    Shell,
    /// The assistant, immediately (no shell round trip).
    Ai,
    /// Ask the user; the default (Enter) is the shell.
    Ask(AskReason),
}

/// How many words a plain statement needs before it is treated as prose.
/// A punctuated sentence (a question, an exclamation, a comma) needs one fewer.
const SENTENCE_WORDS: usize = 4;

/// Spaces at which a *command-shaped* line is spacey enough to be prose rather
/// than a command with arguments (task 093, DC-080 — the owner's heuristic:
/// "count the number of spaces"). A real command with a few arguments rarely
/// gets here: flags, absolute paths and quotes are guarded below.
const PROSE_SPACES: usize = 5;

/// …and when the previous line was answered by the assistant: mid-conversation,
/// two spaces are enough to ask (the owner's second rule).
const PROSE_SPACES_AFTER_AI: usize = 2;

/// …and for these commands, whose names are ordinary English or Swedish words,
/// three spaces are enough: they are exactly the collisions this asks about.
const PROSE_SPACES_TRAP: usize = 3;

/// Commands that read as prose in English or Swedish (`du` is *you*, `man` is
/// *one*, `cat`/`find`/`make`/`sort`/`more` are plain words). Only they lower
/// the space threshold; they never change what a command *does*.
const PROSE_TRAPS: &[&str] = &[
    "at", "cat", "cut", "date", "du", "expr", "false", "find", "head", "join", "kill", "let",
    "less", "make", "man", "more", "nice", "read", "seq", "sleep", "sort", "split", "tail", "test",
    "time", "top", "touch", "true", "wait", "what", "which", "who", "yes",
];

/// Punctuation that marks prose. These never change what a command does, so
/// their presence must not disqualify a sentence: `who wrote this?` is prose,
/// not a request to run `who`. Shell operators (`|&;<>$`*[]{}#=`) are still
/// hard command signals.
const SENTENCE_PUNCT: &str = "?!.,;:";

/// Words that prefix a command and are skipped when finding the real one.
const PREFIXES: [&str; 9] = [
    "sudo", "doas", "command", "exec", "env", "time", "nice", "nohup", "builtin",
];

/// The shell's own built-ins (bash's list, minus the ones that are only
/// meaningful in a script). They are not in `PATH`, so the index does not
/// know them.
const SHELL_BUILTINS: [&str; 51] = [
    "alias", "bg", "bind", "break", "builtin", "cd", "command", "compgen", "complete", "continue",
    "declare", "dirs", "disown", "echo", "enable", "eval", "exec", "exit", "export", "fc", "fg",
    "getopts", "hash", "help", "history", "jobs", "kill", "let", "local", "logout", "popd",
    "printf", "pushd", "pwd", "read", "readonly", "return", "set", "shift", "shopt", "source",
    "suspend", "test", "trap", "type", "typeset", "ulimit", "umask", "unalias", "unset", "wait",
];

/// Whether `word` is a shell built-in.
#[must_use]
pub fn is_shell_builtin(word: &str) -> bool {
    SHELL_BUILTINS.contains(&word)
}

/// The Windows shell's own vocabulary: PowerShell cmdlets, the statements that
/// define aliases, variables and functions, and the PowerShell-only aliases a
/// user types interactively (task 123).
///
/// **Why a list at all.** The router's question is "would the shell run this?"
/// and on Windows the shell is PowerShell, whose verbs (`Set-Alias`,
/// `Get-ChildItem`, `Select-String`) are neither executables on `PATH` nor bash
/// built-ins. They therefore fell through to the assistant, which ran them in
/// `cmd.exe` — where they do not exist — so the line was silently lost. The
/// headline case is `Set-Alias ll ls`, exactly the definition the alias parser
/// (task 118, DC-067) had just learned to *read*.
///
/// **The rule, and where the list stops.** Include a word when a user would
/// plausibly type it at a prompt expecting the shell *and* treating it as shell
/// costs no legitimate question. So:
///
/// - **plain-word aliases are left out** unless they are PowerShell-only
///   (`gci`, `gal`, `sl`, …). `ls`, `cd`, `cat`, `rm`, `cp`, `clear` and `type`
///   are already bash built-ins or real executables, and `kill`, `sleep`,
///   `where`, `ps` and `man` are ordinary English (or Swedish) words whose
///   ambiguity the prose rules already resolve (DC-068, DC-080);
/// - **`ni` is deliberately absent**: it is `New-Item`'s alias and also the
///   Swedish word *ni* ("you"), which starts a sentence in a language this
///   project's owner types. One line that ends in `Ask` instead of a plain
///   answer is not worth it — spell out `New-Item`;
/// - **shape is not a rule.** Matching `Verb-Noun` would swallow prose that
///   happens to contain a hyphenated pair, so the list is explicit;
/// - it is a **routing hint, never a command check**: a line sent to the shell
///   is still the shell's to accept or reject.
///
/// Gated to Windows on purpose (task 123 requirement 3): off Windows these words
/// are not shell vocabulary, and every decision must be exactly what it was
/// before this list existed. [`is_powershell_cmdlet`] answers `false` there.
#[cfg(windows)]
const POWERSHELL_CMDLETS: [&str; 105] = [
    // Defining and inspecting aliases, variables, items, properties and content.
    "Set-Alias",
    "New-Alias",
    "Remove-Alias",
    "Get-Alias",
    "Set-Variable",
    "New-Variable",
    "Remove-Variable",
    "Get-Variable",
    "Set-Item",
    "New-Item",
    "Remove-Item",
    "Get-Item",
    "Rename-Item",
    "Copy-Item",
    "Move-Item",
    "Clear-Item",
    "Set-ItemProperty",
    "New-ItemProperty",
    "Get-ItemProperty",
    "Set-Content",
    "Add-Content",
    "Get-Content",
    "Clear-Content",
    "Set-ExecutionPolicy",
    "Get-ExecutionPolicy",
    "function",
    // Navigating.
    "Set-Location",
    "Push-Location",
    "Pop-Location",
    "Get-Location",
    "New-PSDrive",
    "Get-PSDrive",
    "Remove-PSDrive",
    // Inspecting and handling processes, services, paths and text.
    "Get-ChildItem",
    "Get-Command",
    "Get-Help",
    "Get-Member",
    "Get-History",
    "Get-Process",
    "Stop-Process",
    "Start-Process",
    "Wait-Process",
    "Get-Service",
    "Stop-Service",
    "Start-Service",
    "Restart-Service",
    "Get-EventLog",
    "Get-WinEvent",
    "Get-CimInstance",
    "Get-ComputerInfo",
    "Get-Volume",
    "Get-FileHash",
    "Test-Path",
    "Test-Connection",
    "Resolve-Path",
    "Select-String",
    "Select-Object",
    "Where-Object",
    "ForEach-Object",
    "Sort-Object",
    "Group-Object",
    "Measure-Object",
    // Output, input, jobs and modules.
    "Compare-Object",
    "Out-File",
    "Out-String",
    "Write-Host",
    "Write-Output",
    "Write-Error",
    "Clear-Host",
    "Read-Host",
    "Start-Job",
    "Get-Job",
    "Receive-Job",
    "Stop-Job",
    "Import-Module",
    "Get-Module",
    "Invoke-Command",
    "Invoke-Expression",
    "Invoke-WebRequest",
    "Invoke-RestMethod",
    // PowerShell-only aliases used interactively (see the rule above).
    "gci",
    "gc",
    "gi",
    "si",
    "ri",
    "gal",
    "sal",
    "nal",
    "ral",
    "gv",
    "sv",
    "rv",
    "gm",
    "gps",
    "spps",
    "saps",
    "gcm",
    "cls",
    "iex",
    "iwr",
    "irm",
    "gl",
    "sl",
    "pushd",
    "popd",
];

/// Whether `word` is a PowerShell cmdlet, statement or PowerShell-only alias the
/// router should treat as a shell command (task 123).
///
/// Case-insensitive on Windows, because PowerShell itself is: `set-alias` and
/// `Get-Childitem` both work. Always `false` off Windows — the list does not
/// exist there, so a unix decision cannot change.
#[must_use]
pub fn is_powershell_cmdlet(word: &str) -> bool {
    #[cfg(windows)]
    {
        POWERSHELL_CMDLETS
            .iter()
            .any(|cmdlet| cmdlet.eq_ignore_ascii_case(word))
    }
    #[cfg(not(windows))]
    {
        let _ = word;
        false
    }
}

/// Whether the line carries a shell operator — a pipeline, a sequence, a
/// redirect, a substitution, a glob or a comment (task 093, DC-080).
///
/// Such a line is a shell line whatever its first word is: it is never prose
/// (DC-068 uses the same set to disqualify a sentence), and when the first word
/// is *unknown* the shell is still the right home — bash prints its error and
/// the 127 seam escalates to the assistant, with the line intact and retryable
/// (`foo | grep x`, `$HOME/bin/tool --help`, `# a comment`).
#[must_use]
pub fn has_shell_operator(line: &str) -> bool {
    line.chars().any(|c| "|&;<>$`*[]{}#=".contains(c))
}

/// Whether a command-shaped line is *spacey* enough to be a sentence with a
/// file name, an apostrophe-free odd word or a flag in it (task 093, DC-080).
///
/// The guards come first, and each one means "a deliberate command, never a
/// guess":
///
/// - a shell operator (`|`, `&`, `;`, `>`, `<`, `$`, `` ` ``) is a pipeline,
///   a redirect or a substitution — a command, however many spaces it has;
/// - a quote is a deliberate argument (`git commit -m "x y z"`), and an
///   *unbalanced* one is already [`AskReason::Quote`]'s case;
/// - a token starting with `-`, `~` or `/` is a flag or an absolute/home path
///   (`du -sh /var/log`, `ls -la a b c d e`).
///
/// Then the owner's counts: five spaces always ask; two ask when the previous
/// line was answered by the assistant; three ask for a command whose name is an
/// ordinary word ([`PROSE_TRAPS`]).
#[must_use]
pub fn looks_spacey(line: &str, after_ai: bool) -> bool {
    if line.chars().any(|c| "|&;<>$`".contains(c)) {
        return false;
    }
    if line.contains('\'') || line.contains('"') {
        return false;
    }
    if line
        .split_whitespace()
        .any(|token| token.starts_with('-') || token.starts_with('~') || token.starts_with('/'))
    {
        return false;
    }
    let spaces = line.matches(' ').count();
    if spaces >= PROSE_SPACES {
        return true;
    }
    if after_ai && spaces >= PROSE_SPACES_AFTER_AI {
        return true;
    }
    first_word(line).is_some_and(|word| PROSE_TRAPS.contains(&word)) && spaces >= PROSE_SPACES_TRAP
}

/// Whether a token looks like a path rather than a word (`./x`, `/usr/bin/x`,
/// `~/bin/x`, `../x`). Shape only — whether it exists is the shell's business
/// (and a miss still ends at the 127 seam).
#[must_use]
pub fn looks_like_a_path(token: &str) -> bool {
    token.starts_with('/')
        || token.starts_with("./")
        || token.starts_with("../")
        || token.starts_with("~/")
}

/// The first word of the line, after skipping `VAR=value` assignments, a
/// leading `!` (history expansion) and command prefixes (`sudo`, `env`, …)
/// along with their flags.
#[must_use]
pub fn first_word(line: &str) -> Option<&str> {
    let mut tokens = line.split_whitespace().peekable();
    let mut after_flag = false;
    while let Some(token) = tokens.peek().copied() {
        let assignment = token
            .split_once('=')
            .is_some_and(|(name, _)| !name.is_empty() && !name.contains('/'));
        let prefix = PREFIXES.contains(&token) || token.starts_with('-') || token.starts_with('!');
        // A value that followed a flag (`sudo -u root`) is not the command.
        if assignment || prefix || after_flag {
            // Only a flag consumes the next token as its value; a prefix
            // (`sudo`, `env`, …) is followed by the command itself.
            after_flag = token.starts_with('-');
            tokens.next();
            continue;
        }
        return Some(token.trim_start_matches('\\'));
    }
    None
}

/// Whether a line reads like prose rather than a command: several words, no
/// shell operator or assignment, and no flag-, path-, dot- or hyphen-shaped
/// argument (those mean a real command with arguments).
///
/// Sentence punctuation (questions, exclamations, commas, parentheses,
/// apostrophes) is *prose*, not a command signal. A quote at a token boundary,
/// however, is shell quoting (`echo "a b c"`), and a `.` inside a word is a
/// file name — both stay commands.
#[must_use]
pub fn looks_like_a_sentence(line: &str) -> bool {
    // A genuine shell operator or assignment means a command line, never prose.
    if line.chars().any(|c| "|&;<>$`*[]{}#=".contains(c)) {
        return false;
    }
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let punctuated = line.chars().any(|c| matches!(c, '?' | '!' | '.' | ','));
    let min_words = if punctuated { 3 } else { SENTENCE_WORDS };
    if tokens.len() < min_words {
        return false;
    }
    // An invocation by path (`./deploy.sh a b c`) is a command, never prose.
    if let Some(first) = tokens.first() {
        if looks_like_a_path(first) || first.contains('/') || first.contains('.') {
            return false;
        }
    }
    tokens.iter().skip(1).all(|token| is_plain_word(token))
}

/// Whether `token` reads as a prose word. A quote at either boundary is shell
/// quoting, not prose; an apostrophe *inside* a word (`what's`) is prose. After
/// any trailing sentence punctuation is set aside, the word must carry no
/// flag, path, dot, hyphen or underscore.
fn is_plain_word(token: &str) -> bool {
    if token.starts_with('\'')
        || token.starts_with('"')
        || token.ends_with('\'')
        || token.ends_with('"')
    {
        return false;
    }
    let core = token.trim_end_matches(|c: char| SENTENCE_PUNCT.contains(c));
    if core.is_empty() {
        return false;
    }
    !core.starts_with('-')
        && !core.contains('/')
        && !core.contains('.')
        && !core.contains('-')
        && !core.contains('_')
        && !core.starts_with('~')
}

/// Whether the (already prose-classified) line carries punctuation that makes
/// it unmistakably a sentence rather than a bare run of command-shaped words.
/// Such a line goes straight to the assistant; a plain run still asks.
#[must_use]
fn has_sentence_punctuation(line: &str) -> bool {
    line.chars().any(|c| matches!(c, '?' | '!' | '.' | ','))
}

/// What the router knows about the session beyond the line itself (task 093,
/// DC-080).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context {
    /// The assistant is configured at all — with it off every line is the
    /// shell's, exactly as a plain terminal behaves.
    pub ai_enabled: bool,
    /// The previous line was answered by the assistant: mid-conversation, a
    /// command-shaped line with a couple of spaces is more likely prose.
    pub after_ai: bool,
}

/// Decide where `line` goes. `is_command` is the caller's PATH index (plus
/// anything else it knows).
#[must_use]
pub fn route(line: &str, is_command: &dyn Fn(&str) -> bool, ctx: Context) -> Route {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Route::Shell;
    }
    // A `:`-line belongs to the built-in dispatch, which runs before this.
    if trimmed.starts_with(':') {
        return Route::Shell;
    }
    let Some(word) = first_word(trimmed) else {
        // Only assignments: the shell should have it.
        return Route::Shell;
    };
    let command = is_command(word)
        || is_shell_builtin(word)
        || is_powershell_cmdlet(word)
        || looks_like_a_path(word);
    let quoted = crate::input::has_unbalanced_quote(trimmed);
    if command {
        if ctx.ai_enabled {
            // Prose wins over the quote check: a question with an apostrophe
            // (`find out what's wrong?`) is a sentence, not a shell line that
            // happens to open a quote (DC-068).
            if looks_like_a_sentence(trimmed) {
                if has_sentence_punctuation(trimmed) {
                    return Route::Ai;
                }
                return Route::Ask(AskReason::Sentence);
            }
            // Not sentence-shaped — but a spacey line whose first word is a
            // command is still more likely to be prose than a command with
            // arguments (task 093, DC-080): `du kan läsa README.md åt mig`.
            // Ask, so the default (Enter) stays the shell.
            if looks_spacey(trimmed, ctx.after_ai) {
                return Route::Ask(AskReason::Prose);
            }
        }
        if quoted {
            return Route::Ask(AskReason::Quote);
        }
        return Route::Shell;
    }
    if ctx.ai_enabled {
        // Not a command… but a line with a shell operator is still a shell
        // line (task 093, DC-080): bash either runs it or reports the error,
        // and the 127 seam still offers the assistant with the line intact.
        // Without an operator the DC-044 rule stands: prose goes straight to
        // the assistant, no bash round trip.
        if has_shell_operator(trimmed) {
            return Route::Shell;
        }
        Route::Ai
    } else {
        // No assistant: bash prints its error, as it always did.
        Route::Shell
    }
}

/// The prompt line shown for an [`Route::Ask`].
#[must_use]
pub fn ask_line(reason: AskReason, line: &str) -> String {
    match reason {
        // The quote prompt is DC-020's, kept verbatim.
        AskReason::Quote => crate::app::quote_choice_line(line),
        AskReason::Sentence => crate::i18n::ta(
            "intent-that-reads-like-a-sentence-run-in",
            &[("arg1", format!("{}", first_word(line).unwrap_or(line)))],
        ),
        AskReason::Prose => crate::i18n::ta(
            "intent-that-could-be-a-sentence-for-the",
            &[("arg1", format!("{}", first_word(line).unwrap_or(line)))],
        ),
        // The line could not be read back (task 107, DC-092): never a silent
        // forward. The gate **shows the exact text** it would send (card 128,
        // BR-003), the way the quote gate shows its line, so accepting is
        // never a blind forward. The default (Enter) is still the shell.
        AskReason::Unsure => crate::i18n::ta(
            "intent-the-line-could-not-be-read-back",
            &[("line", line.to_owned())],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The router's session context: assistant on (or off), and whether the
    /// previous line went to it.
    fn ctx(ai_enabled: bool, after_ai: bool) -> Context {
        Context {
            ai_enabled,
            after_ai,
        }
    }

    /// A stand-in PATH index: `git`, `ls`, `vi`, `cargo`.
    fn known(word: &str) -> bool {
        [
            "git",
            "ls",
            "vi",
            "vim",
            "cargo",
            "docker",
            "grep",
            "apt",
            "systemctl",
            // Words that are also commands but are common at the start of a
            // prose question (DC-068).
            "who",
            "find",
            "make",
            "echo",
            // The Swedish prose collisions of task 093 (DC-080): `du` (you)
            // and `man` (one) are real commands.
            "du",
            "man",
            "sort",
            "test",
            "cat",
        ]
        .contains(&word)
    }

    /// Task 093 (DC-080): the owner's Swedish sentence whose first word is the
    /// `du` command asks instead of running in the shell.
    #[test]
    fn a_prose_sentence_with_a_command_first_word_asks() {
        let line = "du kan kan läsa README.md åt mig och sammanfatta";
        assert_eq!(
            route(line, &known, ctx(true, false)),
            Route::Ask(AskReason::Prose)
        );
        // The prompt names the word that collided and both choices.
        let prompt = ask_line(AskReason::Prose, line);
        assert!(prompt.contains("`du`"), "{prompt}");
        assert!(prompt.contains("y = assistant"), "{prompt}");
        assert!(prompt.contains("shell"), "{prompt}");
        // Reversed roles: `man` is *one* in Swedish.
        assert_eq!(
            route(
                "man kan läsa README.md åt mig och sammanfatta",
                &known,
                ctx(true, false)
            ),
            Route::Ask(AskReason::Prose)
        );
    }

    /// The guards: a flag, an absolute path, an operator or a quote means a
    /// deliberate command, however many spaces it has.
    #[test]
    fn a_deliberate_command_shape_never_asks() {
        for line in [
            "du -sh /var/log",
            "ls -la /a /b /c /d",
            "man -k printf",
            "cat a b c d e | sort -r",
            "du kan läsa README.md åt mig & sammanfatta",
            "git commit -m \"a b c d e f\"",
        ] {
            assert_eq!(
                route(line, &known, ctx(true, false)),
                Route::Shell,
                "{line} is a command"
            );
        }
    }

    /// A conversation in progress lowers the bar (the owner's second rule): two
    /// spaces are enough to ask, and a turn that went to the shell resets it.
    #[test]
    fn a_previous_assistant_turn_lowers_the_bar() {
        let line = "git läser README.md åt mig";
        assert_eq!(route(line, &known, ctx(true, false)), Route::Shell);
        assert_eq!(
            route(line, &known, ctx(true, true)),
            Route::Ask(AskReason::Prose)
        );
        // A real command with flags stays a command either way.
        assert_eq!(
            route("git status -sb", &known, ctx(true, true)),
            Route::Shell
        );
        assert_eq!(
            route("git add a b c d e", &known, ctx(true, true)),
            Route::Ask(AskReason::Sentence),
            "an all-plain-word run is the sentence case, which asks first"
        );
    }

    /// A command whose name is an ordinary word asks sooner than others.
    #[test]
    fn a_prose_trap_word_lowers_the_bar_on_its_own() {
        let line = "du läser README.md åt mig";
        assert_eq!(
            route(line, &known, ctx(true, false)),
            Route::Ask(AskReason::Prose)
        );
        assert_eq!(
            route("git läser README.md åt mig", &known, ctx(true, false)),
            Route::Shell,
            "the same shape without a trap word is a command"
        );
        // Two words are never enough, trap or not.
        assert_eq!(
            route("du README.md", &known, ctx(true, false)),
            Route::Shell
        );
        assert_eq!(route("sort filen", &known, ctx(true, true)), Route::Shell);
    }

    /// With the assistant off, nothing is asked: plain terminal behaviour.
    #[test]
    fn no_assistant_never_asks_about_prose() {
        assert_eq!(
            route(
                "du kan läsa README.md åt mig och sammanfatta",
                &known,
                ctx(false, true)
            ),
            Route::Shell
        );
    }

    #[test]
    fn a_known_command_goes_to_the_shell() {
        assert_eq!(route("git status", &known, ctx(true, false)), Route::Shell);
        assert_eq!(route("ls -la /tmp", &known, ctx(true, false)), Route::Shell);
        assert_eq!(
            route("cargo build --release", &known, ctx(true, false)),
            Route::Shell
        );
    }

    #[test]
    fn a_shell_alias_goes_to_the_shell() {
        // DC-067: the caller's set includes the names the shell defines, so
        // `ll` (an alias) must not be mistaken for prose.
        let with_aliases = |word: &str| known(word) || ["ll", "gs"].contains(&word);
        assert_eq!(route("ll", &with_aliases, ctx(true, false)), Route::Shell);
        assert_eq!(
            route("ll -la", &with_aliases, ctx(true, false)),
            Route::Shell
        );
        assert_eq!(
            route("gs main", &with_aliases, ctx(true, false)),
            Route::Shell
        );
    }

    #[test]
    fn a_builtin_goes_to_the_shell() {
        assert_eq!(route("cd ..", &known, ctx(true, false)), Route::Shell);
        assert_eq!(
            route("export FOO=bar", &known, ctx(true, false)),
            Route::Shell
        );
        assert_eq!(route("pwd", &known, ctx(true, false)), Route::Shell);
    }

    /// Task 123: on Windows a typed PowerShell cmdlet is the shell's line, not a
    /// sentence for the assistant. The `known` index deliberately knows none of
    /// these words, so the cmdlet list alone has to make the decision.
    #[cfg(windows)]
    #[test]
    fn windows_routes_every_powershell_cmdlet_to_the_shell() {
        for cmdlet in POWERSHELL_CMDLETS {
            let lines = [
                (*cmdlet).to_owned(),
                format!("{cmdlet} ll ls"),
                format!("{cmdlet} -Recurse ."),
            ];
            for line in &lines {
                assert_eq!(
                    route(line, &known, ctx(true, false)),
                    Route::Shell,
                    "`{line}` is PowerShell's line"
                );
            }
        }
    }

    /// The invariant behind task 123, for every entry and both conversation
    /// states: a cmdlet-shaped line is **never** handed to the assistant.
    ///
    /// Mid-conversation the spacey heuristic may still *ask* (task 093, DC-080)
    /// — `Set-Alias ll ls` right after an assistant turn trips the two-space
    /// rule — and that is fine: `Ask` defaults to the shell (Enter runs it), so
    /// the user keeps the line either way. What must never happen is the line
    /// going to the model, which would run it in `cmd.exe`.
    #[cfg(windows)]
    #[test]
    fn a_cmdlet_line_is_never_handed_to_the_assistant() {
        for cmdlet in POWERSHELL_CMDLETS {
            let line = format!("{cmdlet} ll ls");
            for after_ai in [false, true] {
                let decision = route(&line, &known, ctx(true, after_ai));
                assert_ne!(
                    decision,
                    Route::Ai,
                    "`{line}` (after_ai={after_ai}) must not go to the assistant"
                );
            }
        }
    }

    /// Task 123 requirement 1: prose that merely *starts* with a cmdlet word is
    /// still answerable — DC-068's sentence rule is unchanged by the new list.
    #[cfg(windows)]
    #[test]
    fn prose_that_begins_with_a_cmdlet_word_still_reaches_the_assistant() {
        assert_eq!(
            route(
                "Get-ChildItem find the log file I need?",
                &known,
                ctx(true, false)
            ),
            Route::Ai
        );
        assert_eq!(
            route("Set-Location is the wrong name", &known, ctx(true, false)),
            Route::Ask(AskReason::Sentence)
        );
    }

    /// The card's three classes, named. A transcription slip in the list above
    /// must fail a test, not a user: the two exhaustive tests iterate whatever
    /// *is* there, so an accidentally dropped entry is invisible to them.
    #[cfg(windows)]
    #[test]
    fn the_named_candidates_are_in_the_cmdlet_list() {
        for named in [
            // Aliases and variables - the headline case.
            "Set-Alias",
            "New-Alias",
            "Remove-Alias",
            "Set-Variable",
            "New-Variable",
            "function",
            // Navigation.
            "Set-Location",
            "Push-Location",
            "Pop-Location",
            // Inspection and handling.
            "Get-ChildItem",
            "Get-Command",
            "Get-Help",
            "Get-Member",
            "Get-History",
            "Select-String",
            "Test-Path",
            // PowerShell-only aliases.
            "gci",
            "gal",
            "sl",
        ] {
            assert!(
                is_powershell_cmdlet(named),
                "`{named}` must be shell vocabulary"
            );
        }
        // Case-insensitive, because PowerShell is: both spellings are the shell's.
        assert!(is_powershell_cmdlet("set-alias"));
        assert!(is_powershell_cmdlet("GET-CHILDITEM"));
        // Deliberately absent: `ni` is also the Swedish word for "you".
        assert!(!is_powershell_cmdlet("ni"));
    }

    /// Task 123 requirement 3: off Windows the list does not exist, so the very
    /// lines the Windows router sends to its shell keep the decision they had
    /// before — an unknown first word with the assistant on is the model's.
    #[cfg(not(windows))]
    #[test]
    fn a_powershell_cmdlet_is_not_shell_vocabulary_off_windows() {
        assert!(!is_powershell_cmdlet("Set-Alias"));
        assert!(!is_powershell_cmdlet("Get-ChildItem"));
        assert_eq!(
            route("Set-Alias ll ls", &known, ctx(true, false)),
            Route::Ai
        );
    }

    #[test]
    fn a_phrase_goes_straight_to_the_assistant() {
        assert_eq!(
            route("explain the widget", &known, ctx(true, false)),
            Route::Ai
        );
        assert_eq!(
            route("what does this error mean", &known, ctx(true, false)),
            Route::Ai
        );
        // A first word that is not on this machine.
        assert_eq!(
            route(
                "startpage höll på att gå igenom kodbasen",
                &known,
                ctx(true, false)
            ),
            Route::Ai
        );
    }

    #[test]
    fn with_the_assistant_off_everything_goes_to_the_shell() {
        assert_eq!(
            route("explain the widget", &known, ctx(false, false)),
            Route::Shell
        );
        assert_eq!(
            route(
                "vi höll på att gå igenom kodbasen här",
                &known,
                ctx(false, false)
            ),
            Route::Shell
        );
    }

    #[test]
    fn a_command_shaped_sentence_asks() {
        // `vi` is a real command (the editor), but this reads like prose: the
        // owner's exact example. Ask rather than opening the editor.
        assert_eq!(
            route(
                "vi höll på att gå igenom kodbasen här",
                &known,
                ctx(true, false)
            ),
            Route::Ask(AskReason::Sentence)
        );
        assert_eq!(
            route("ls vi har många filer här", &known, ctx(true, false)),
            Route::Ask(AskReason::Sentence)
        );
    }

    #[test]
    fn a_command_with_arguments_never_asks() {
        // Flags, paths, dots: a real command line.
        assert_eq!(
            route("ls -la var log nginx", &known, ctx(true, false)),
            Route::Shell
        );
        // No flags, no paths, four words: this one asks (Enter = shell).
        assert_eq!(
            route("ls var log nginx", &known, ctx(true, false)),
            Route::Ask(AskReason::Sentence)
        );
        assert_eq!(
            route("git log oneline", &known, ctx(true, false)),
            Route::Shell
        );
        // A hyphenated argument (a package name) too.
        assert_eq!(
            route(
                "command apt install build-essential",
                &known,
                ctx(true, false)
            ),
            Route::Shell
        );
        // `command` is a prefix, `apt` the command, the hyphenated package
        // name an argument: not prose.
    }

    #[test]
    fn a_path_or_a_prefixed_command_is_a_command() {
        assert_eq!(
            route("./deploy.sh now please", &known, ctx(true, false)),
            Route::Shell
        );
        assert_eq!(
            route("/usr/local/bin/tool a b c", &known, ctx(true, false)),
            Route::Shell
        );
        assert_eq!(
            route("FOO=1 BAR=2 cargo run", &known, ctx(true, false)),
            Route::Shell
        );
        // A prefix and its command, four plain words: this one asks (the
        // heuristic's known cost — Enter runs it in the shell).
        assert_eq!(
            route("sudo systemctl restart nginx", &known, ctx(true, false)),
            Route::Ask(AskReason::Sentence)
        );
    }

    #[test]
    fn an_unterminated_quote_with_a_command_asks_about_the_quote() {
        assert_eq!(
            route("echo \"hello", &known, ctx(true, false)),
            Route::Ask(AskReason::Quote)
        );
        assert_eq!(
            route("grep -r \"foo .", &known, ctx(true, false)),
            Route::Ask(AskReason::Quote)
        );
        // A quoted phrase with no command first word is prose: straight to
        // the assistant (the stopping the owner complained about).
        assert_eq!(
            route("explain \"the widget", &known, ctx(true, false)),
            Route::Ai
        );
    }

    #[test]
    fn a_punctuated_sentence_goes_straight_to_the_assistant() {
        // The owner's report (DC-068): a `?` used to disqualify the sentence
        // heuristic, so a question whose first word is a command (`who`,
        // `find`, `make`) ran in the shell instead of reaching the AI.
        assert_eq!(
            route("who wrote this?", &known, ctx(true, false)),
            Route::Ai
        );
        assert_eq!(
            route("find out what's wrong!", &known, ctx(true, false)),
            Route::Ai
        );
        assert_eq!(
            route("make sense of this, please", &known, ctx(true, false)),
            Route::Ai
        );
        // Parentheses and apostrophes are prose signals too.
        assert_eq!(
            route(
                "find this (the one in src) confusing?",
                &known,
                ctx(true, false)
            ),
            Route::Ai
        );
    }

    #[test]
    fn a_question_with_an_apostrophe_is_prose_not_a_quote_stop() {
        // `what's` opens an unbalanced shell quote, but the sentence test now
        // runs first, so the line is prose rather than a quote stop.
        assert_eq!(
            route("find out what's wrong?", &known, ctx(true, false)),
            Route::Ai
        );
    }

    #[test]
    fn shell_quoting_and_operators_are_still_commands() {
        // A quote at a token boundary is shell quoting, not prose.
        assert_eq!(
            route("echo \"hello world again\"", &known, ctx(true, false)),
            Route::Shell
        );
        assert_eq!(
            route("echo 'a b c'", &known, ctx(true, false)),
            Route::Shell
        );
        // Real operators and globs keep a line in the shell.
        assert_eq!(
            route("find . -name '*.rs'", &known, ctx(true, false)),
            Route::Shell
        );
        assert_eq!(
            route("ls vi har filer | wc -l", &known, ctx(true, false)),
            Route::Shell
        );
        // A real command with arguments that happen to be plain words still
        // asks (Enter = the shell) unless it carries sentence punctuation.
        assert_eq!(
            route("sudo systemctl restart nginx", &known, ctx(true, false)),
            Route::Ask(AskReason::Sentence)
        );
    }

    #[test]
    fn builtin_and_meta_lines_are_left_alone() {
        assert_eq!(route("", &known, ctx(true, false)), Route::Shell);
        assert_eq!(route("   ", &known, ctx(true, false)), Route::Shell);
        assert_eq!(route(":new", &known, ctx(true, false)), Route::Shell);
        assert_eq!(route("FOO=bar", &known, ctx(true, false)), Route::Shell);
    }

    #[test]
    fn the_ask_prompt_names_the_shell_side_and_the_default() {
        let prompt = ask_line(AskReason::Sentence, "ls vi har många filer här");
        assert!(prompt.contains("sentence"));
        assert!(prompt.contains("ls"));
        assert!(prompt.contains("assistant"));
        assert!(prompt.contains("shell"));
    }

    #[test]
    fn the_unsure_prompt_says_the_line_could_not_be_read_back() {
        // Task 107: a stale line that cannot be reconciled asks; the default
        // (Enter) is still the shell, and the text names the ambiguity.
        // Card 128 (BR-003): the gate must show the exact text it will send —
        // accepting is never a forward of text the owner has not seen.
        let prompt = ask_line(AskReason::Unsure, "can you search online");
        assert!(prompt.contains("could not be read back"), "{prompt}");
        assert!(
            prompt.contains("can you search online"),
            "the gate shows the exact line: {prompt}"
        );
        assert!(prompt.contains("y = assistant"), "{prompt}");
        assert!(prompt.contains("shell"), "{prompt}");
    }

    #[test]
    fn the_word_finder_skips_prefixes_and_assignments() {
        assert_eq!(first_word("git status"), Some("git"));
        assert_eq!(first_word("sudo -u root ls"), Some("ls"));
        assert_eq!(first_word("FOO=1 BAR=2 make"), Some("make"));
        assert_eq!(first_word("!42"), None);
        assert_eq!(first_word("env"), None);
        assert_eq!(first_word("  ls  "), Some("ls"));
    }
}
