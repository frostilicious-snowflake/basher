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
//! - the first word is a command (a PATH executable, a shell built-in, or a
//!   path) → **shell**;
//! - the first word is not a command and the assistant is on → **assistant**
//!   (no bash round trip, no error line);
//! - the first word *is* a command but the line reads like a sentence
//!   (`vi höll på att gå igenom kodbasen här`) → **ask**: run it in the shell,
//!   or send it to the assistant. `y` sends it to the assistant; `n`/Enter
//!   runs it in the shell — so the behaviour a command-shaped line had before
//!   is one keypress away and never a surprise;
//! - a line with an unterminated quote whose first word is a command → **ask**
//!   (DC-020's case: bash would swallow the Enter into `PS2`);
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

/// How many words before a command-shaped line is treated as prose.
const SENTENCE_WORDS: usize = 4;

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
/// shell punctuation, no assignments or quotes, and no flag-, path- or
/// hyphen-shaped argument (those mean a real command with arguments).
#[must_use]
pub fn looks_like_a_sentence(line: &str) -> bool {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < SENTENCE_WORDS {
        return false;
    }
    // An invocation by path (`./deploy.sh a b c`) is a command, never prose.
    if let Some(first) = tokens.first() {
        if looks_like_a_path(first) || first.contains('/') || first.contains('.') {
            return false;
        }
    }
    if line.chars().any(|c| "|&;<>()$`*?[]{}#\"'=".contains(c)) {
        return false;
    }
    tokens.iter().skip(1).all(|token| {
        !token.starts_with('-')
            && !token.contains('/')
            && !token.contains('.')
            && !token.contains('-')
            && !token.contains('_')
            && !token.starts_with('~')
    })
}

/// Decide where `line` goes. `is_command` is the caller's PATH index (plus
/// anything else it knows); `ai_enabled` is whether the assistant is
/// configured at all — with it off, every line is the shell's, exactly as a
/// plain terminal behaves.
#[must_use]
pub fn route(line: &str, is_command: &dyn Fn(&str) -> bool, ai_enabled: bool) -> Route {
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
    let command = is_command(word) || is_shell_builtin(word) || looks_like_a_path(word);
    let quoted = crate::input::has_unbalanced_quote(trimmed);
    if command {
        if quoted {
            return Route::Ask(AskReason::Quote);
        }
        if ai_enabled && looks_like_a_sentence(trimmed) {
            return Route::Ask(AskReason::Sentence);
        }
        return Route::Shell;
    }
    if ai_enabled {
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
        AskReason::Sentence => format!(
            "that reads like a sentence: run `{}` in the shell, or send it to the assistant? \
             [y = assistant · ⏎/n = shell]",
            first_word(line).unwrap_or(line)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        ]
        .contains(&word)
    }

    #[test]
    fn a_known_command_goes_to_the_shell() {
        assert_eq!(route("git status", &known, true), Route::Shell);
        assert_eq!(route("ls -la /tmp", &known, true), Route::Shell);
        assert_eq!(route("cargo build --release", &known, true), Route::Shell);
    }

    #[test]
    fn a_shell_alias_goes_to_the_shell() {
        // DC-067: the caller's set includes the names the shell defines, so
        // `ll` (an alias) must not be mistaken for prose.
        let with_aliases = |word: &str| known(word) || ["ll", "gs"].contains(&word);
        assert_eq!(route("ll", &with_aliases, true), Route::Shell);
        assert_eq!(route("ll -la", &with_aliases, true), Route::Shell);
        assert_eq!(route("gs main", &with_aliases, true), Route::Shell);
    }

    #[test]
    fn a_builtin_goes_to_the_shell() {
        assert_eq!(route("cd ..", &known, true), Route::Shell);
        assert_eq!(route("export FOO=bar", &known, true), Route::Shell);
        assert_eq!(route("pwd", &known, true), Route::Shell);
    }

    #[test]
    fn a_phrase_goes_straight_to_the_assistant() {
        assert_eq!(route("explain the widget", &known, true), Route::Ai);
        assert_eq!(route("what does this error mean", &known, true), Route::Ai);
        // A first word that is not on this machine.
        assert_eq!(
            route("startpage höll på att gå igenom kodbasen", &known, true),
            Route::Ai
        );
    }

    #[test]
    fn with_the_assistant_off_everything_goes_to_the_shell() {
        assert_eq!(route("explain the widget", &known, false), Route::Shell);
        assert_eq!(
            route("vi höll på att gå igenom kodbasen här", &known, false),
            Route::Shell
        );
    }

    #[test]
    fn a_command_shaped_sentence_asks() {
        // `vi` is a real command (the editor), but this reads like prose: the
        // owner's exact example. Ask rather than opening the editor.
        assert_eq!(
            route("vi höll på att gå igenom kodbasen här", &known, true),
            Route::Ask(AskReason::Sentence)
        );
        assert_eq!(
            route("ls vi har många filer här", &known, true),
            Route::Ask(AskReason::Sentence)
        );
    }

    #[test]
    fn a_command_with_arguments_never_asks() {
        // Flags, paths, dots: a real command line.
        assert_eq!(route("ls -la var log nginx", &known, true), Route::Shell);
        // No flags, no paths, four words: this one asks (Enter = shell).
        assert_eq!(
            route("ls var log nginx", &known, true),
            Route::Ask(AskReason::Sentence)
        );
        assert_eq!(route("git log oneline", &known, true), Route::Shell);
        // A hyphenated argument (a package name) too.
        assert_eq!(
            route("command apt install build-essential", &known, true),
            Route::Shell
        );
        // `command` is a prefix, `apt` the command, the hyphenated package
        // name an argument: not prose.
    }

    #[test]
    fn a_path_or_a_prefixed_command_is_a_command() {
        assert_eq!(route("./deploy.sh now please", &known, true), Route::Shell);
        assert_eq!(
            route("/usr/local/bin/tool a b c", &known, true),
            Route::Shell
        );
        assert_eq!(route("FOO=1 BAR=2 cargo run", &known, true), Route::Shell);
        // A prefix and its command, four plain words: this one asks (the
        // heuristic's known cost — Enter runs it in the shell).
        assert_eq!(
            route("sudo systemctl restart nginx", &known, true),
            Route::Ask(AskReason::Sentence)
        );
    }

    #[test]
    fn an_unterminated_quote_with_a_command_asks_about_the_quote() {
        assert_eq!(
            route("echo \"hello", &known, true),
            Route::Ask(AskReason::Quote)
        );
        assert_eq!(
            route("grep -r \"foo .", &known, true),
            Route::Ask(AskReason::Quote)
        );
        // A quoted phrase with no command first word is prose: straight to
        // the assistant (the stopping the owner complained about).
        assert_eq!(route("explain \"the widget", &known, true), Route::Ai);
    }

    #[test]
    fn builtin_and_meta_lines_are_left_alone() {
        assert_eq!(route("", &known, true), Route::Shell);
        assert_eq!(route("   ", &known, true), Route::Shell);
        assert_eq!(route(":new", &known, true), Route::Shell);
        assert_eq!(route("FOO=bar", &known, true), Route::Shell);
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
    fn the_word_finder_skips_prefixes_and_assignments() {
        assert_eq!(first_word("git status"), Some("git"));
        assert_eq!(first_word("sudo -u root ls"), Some("ls"));
        assert_eq!(first_word("FOO=1 BAR=2 make"), Some("make"));
        assert_eq!(first_word("!42"), None);
        assert_eq!(first_word("env"), None);
        assert_eq!(first_word("  ls  "), Some("ls"));
    }
}
