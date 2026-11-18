//! The user's shell-defined command names: aliases and functions.
//!
//! The line router (DC-044) decides where a submitted line goes by its first
//! word. It knows Basher's PATH index and the shell's built-ins, but not the
//! names a user defines in their rc files. So `ll` (`alias ll='eza -lh'`) was
//! "not a command" and went to the assistant instead of the shell — the user's
//! aliases stopped working exactly when the assistant was enabled (DC-067).
//!
//! This module supplies those names by reading the rc files, **not** by
//! spawning the shell: startup stays cheap, the user's rc never runs outside
//! the PTY, and the parser is pure and unit-tested. The file list follows the
//! shell's name (`bash`, `zsh`, `fish`); an unknown shell (a wrapper script in
//! `$SHELL`, as the smoke harness uses) reads the bash files, which is the
//! harnesses' convention. The caller passes the shell resolved by
//! `terminal::pty::shell` (DC-098), so the rc files parsed are the ones the
//! spawned shell actually reads.
//!
//! Over-approximation is harmless: a name collected from a conditional branch
//! that did not run still routes to the shell, and bash's own error is caught
//! by the `command not found` (127) seam, which sends the line to the
//! assistant. Under-approximation is the bug this module fixes.

use std::collections::HashSet;
use std::path::Path;

/// The rc files read for bash, in the order the shell would read them.
const BASH_FILES: &[&str] = &[
    ".bashrc",
    ".bash_aliases",
    ".bash_profile",
    ".bash_login",
    ".profile",
];

/// The rc files read for zsh.
const ZSH_FILES: &[&str] = &[".zshenv", ".zshrc", ".zprofile", ".zlogin"];

/// The rc file read for fish (aliases are `alias` definitions there too).
const FISH_FILES: &[&str] = &[".config/fish/config.fish"];

/// Collect the alias and function names defined in the rc files of `shell`
/// under `home`.
///
/// Missing or unreadable files are skipped silently: this is a routing aid,
/// never a reason to fail startup.
#[must_use]
pub fn names(shell: &str, home: Option<&Path>) -> HashSet<String> {
    let Some(home) = home else {
        return HashSet::new();
    };
    let mut names = HashSet::new();
    for relative in rc_files(shell) {
        if let Ok(contents) = std::fs::read_to_string(home.join(relative)) {
            names.extend(names_in(&contents));
        }
    }
    names
}

/// The rc files read for `shell` (relative to `$HOME`).
///
/// The name is matched loosely (`/usr/bin/zsh`, `zsh`, a `zsh` symlink) and an
/// unrecognised shell falls back to the bash list.
#[must_use]
pub fn rc_files(shell: &str) -> &'static [&'static str] {
    let name = Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if name.contains("zsh") {
        ZSH_FILES
    } else if name.contains("fish") {
        FISH_FILES
    } else {
        BASH_FILES
    }
}

/// Collect the alias and function names defined in one rc file's contents.
///
/// The parser is deliberately lexical: it reads `alias name=value` (several
/// per line, quoted values with spaces, `alias -g`), `unalias name`/`-a`, and
/// the three function-definition shapes (`name() {`, `name () {`,
/// `function name {`). Anything else is ignored. It does not evaluate the
/// file, so a definition inside an untaken `if` counts — see the module docs
/// for why over-approximation is safe.
#[must_use]
pub fn names_in(contents: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for line in logical_lines(contents) {
        learn(&line, &mut names);
    }
    names
}

/// Learn the definitions a line typed *during* the session just made, so an
/// `alias` the user creates at the prompt behaves like one from the rc file on
/// the next invocation.
///
/// The line has already been routed (an `alias` line is a shell built-in, so
/// the shell gets it); this only keeps the router's set in step with what the
/// shell is about to define.
pub fn learn(line: &str, names: &mut HashSet<String>) {
    let tokens = tokens(line);
    let mut index = 0;
    while index < tokens.len() {
        // Only a statement's first word defines or removes an alias:
        // `echo alias x=y` is text, not a definition.
        let at_start = index == 0 || tokens[index - 1] == ";";
        match (tokens[index].as_str(), at_start) {
            ("alias", true) => index = alias_names(&tokens, index, names),
            ("unalias", true) => index = unalias_names(&tokens, index, names),
            _ => index += 1,
        }
    }
    function_name(&tokens, names);
}

/// Read the names from an `alias` statement starting at `at`; returns the
/// index after the statement's arguments.
fn alias_names(tokens: &[String], at: usize, names: &mut HashSet<String>) -> usize {
    let mut index = at + 1;
    while index < tokens.len() && tokens[index] != ";" {
        let token = &tokens[index];
        // `alias -g name=…`, `alias -- name=…`, and `alias -p` (print only).
        if token.starts_with('-') {
            index += 1;
            continue;
        }
        match token.split_once('=') {
            Some((name, _)) => {
                if !insert_name(name, names) {
                    break;
                }
                index += 1;
            }
            // `alias name` prints one alias; there are no more names.
            None => break,
        }
    }
    index
}

/// Apply an `unalias` statement starting at `at`.
fn unalias_names(tokens: &[String], at: usize, names: &mut HashSet<String>) -> usize {
    let mut index = at + 1;
    let mut all = false;
    while index < tokens.len() && tokens[index] != ";" {
        let token = &tokens[index];
        if token == "-a" {
            all = true;
        } else if !token.starts_with('-') {
            names.remove(token);
        }
        index += 1;
    }
    if all {
        names.clear();
    }
    index
}

/// Insert the name from a function-definition line, if it has one.
fn function_name(tokens: &[String], names: &mut HashSet<String>) {
    let Some(first) = tokens.first() else {
        return;
    };
    if first == "function" {
        if let Some(name) = tokens.get(1) {
            // `function name() {` is a definition by shape; `function name {`
            // needs the body's opening brace. `function of time` (prose) has
            // neither and must not add `of`.
            let defined = name.ends_with("()") || tokens.get(2).map(String::as_str) == Some("{");
            if defined {
                insert_name(name.strip_suffix("()").unwrap_or(name), names);
            }
        }
        return;
    }
    if let Some(name) = first.strip_suffix("()") {
        insert_name(name, names);
        return;
    }
    if tokens.get(1).map(String::as_str) == Some("()") {
        insert_name(first, names);
    }
}

/// Insert `name` when it looks like a command name; return whether it did.
fn insert_name(name: &str, names: &mut HashSet<String>) -> bool {
    if is_command_name(name) {
        names.insert(name.to_owned());
        true
    } else {
        false
    }
}

/// Whether `name` plausibly names a command.
///
/// Deliberately narrower than bash (which allows almost any word before `=`)
/// so a parse slip cannot stuff prose into the command set: no empty name, no
/// leading dash, no path, quote, `=`, or shell expansion character.
fn is_command_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.contains('/')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '@' | ':'))
}

/// Join backslash-continued lines into one logical line.
fn logical_lines(contents: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for line in contents.lines() {
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(line);
        if continues(&current) {
            current.pop();
            continue;
        }
        lines.push(std::mem::take(&mut current));
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// Whether the logical line ends in an odd number of backslashes (a
/// continuation).
fn continues(line: &str) -> bool {
    let trimmed = line.trim_end();
    trimmed.chars().rev().take_while(|&c| c == '\\').count() % 2 == 1
}

/// Split one line into shell-ish tokens: whitespace outside quotes separates
/// them, a `;` outside quotes is its own token, quotes and escapes keep a
/// value together, and an unquoted `#` at a word start ends the line.
fn tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if single {
            current.push(ch);
            if ch == '\'' {
                single = false;
            }
            continue;
        }
        if double {
            current.push(ch);
            if ch == '"' {
                double = false;
            }
            continue;
        }
        match ch {
            '\\' => {
                current.push(ch);
                escaped = true;
            }
            '\'' => {
                current.push(ch);
                single = true;
            }
            '"' => {
                current.push(ch);
                double = true;
            }
            '#' if current.is_empty() => break,
            ';' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push(";".to_owned());
            }
            c if c.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_with_quoted_values_and_spaces() {
        let names = names_in("alias ll='eza -lh'\nalias la=\"eza -lah\"\n  alias gs=git-status\n");
        for name in ["ll", "la", "gs"] {
            assert!(names.contains(name), "{name}: {names:?}");
        }
    }

    #[test]
    fn several_aliases_on_one_line() {
        let names = names_in("alias g=git ga='git add' gc='git commit'");
        assert!(names.contains("g"));
        assert!(names.contains("ga"));
        assert!(names.contains("gc"));
    }

    #[test]
    fn quoted_equals_and_spaces_do_not_leak_names() {
        // The `FOO=bar` is inside the value: it must not become a "command".
        let names = names_in("alias ll='echo FOO=bar baz'");
        assert_eq!(names, HashSet::from(["ll".to_owned()]));
    }

    #[test]
    fn options_are_skipped_and_print_only_alias_adds_nothing() {
        assert_eq!(
            names_in("alias -g G='| grep'"),
            HashSet::from(["G".to_owned()])
        );
        assert!(names_in("alias -p").is_empty());
        assert!(names_in("alias ll").is_empty());
    }

    #[test]
    fn comments_and_text_are_ignored() {
        let names = names_in(
            "# alias nope='not a definition'\nalias yes='ok' # trailing\necho \"alias no=x\"\n",
        );
        assert_eq!(names, HashSet::from(["yes".to_owned()]));
    }

    #[test]
    fn the_function_shapes_are_recognized() {
        let cases = [
            ("foo() { echo x; }", "foo"),
            ("bar () { echo x; }", "bar"),
            ("function baz { echo x; }", "baz"),
            ("function qux() { echo x; }", "qux"),
        ];
        for (line, expected) in cases {
            let names = names_in(line);
            assert!(names.contains(expected), "{line}: {names:?}");
        }
    }

    #[test]
    fn unalias_removes_and_dash_a_clears() {
        let names = names_in("alias a=1 b=2\nunalias a\n");
        assert_eq!(names, HashSet::from(["b".to_owned()]));
        let names = names_in("alias a=1 b=2\nunalias -a\nalias c=3\n");
        assert_eq!(names, HashSet::from(["c".to_owned()]));
    }

    #[test]
    fn a_continued_alias_line_is_joined() {
        let names = names_in("alias long='one \\\n two'\n");
        assert!(names.contains("long"));
    }

    #[test]
    fn learn_tracks_aliases_defined_during_the_session() {
        let mut names = HashSet::new();
        learn("alias ll='eza -lh'", &mut names);
        assert!(names.contains("ll"));
        learn("unalias ll", &mut names);
        assert!(!names.contains("ll"));
        learn("mkcd() { mkdir -p \"$1\"; }", &mut names);
        assert!(names.contains("mkcd"));
    }

    #[test]
    fn rc_files_follow_the_shell_name() {
        assert_eq!(rc_files("/bin/bash")[0], ".bashrc");
        assert_eq!(rc_files("/usr/bin/zsh")[0], ".zshenv");
        assert_eq!(
            rc_files("/usr/local/bin/fish")[0],
            ".config/fish/config.fish"
        );
        // A wrapper or an unknown shell reads the bash files (the default).
        assert_eq!(rc_files("/tmp/clean.sh")[0], ".bashrc");
    }

    #[test]
    fn names_reads_the_rc_files_under_home() {
        let home = std::env::temp_dir().join(format!("basher-aliases-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".bashrc"), "alias ll='eza -lh'\n").unwrap();
        let names = names("/bin/bash", Some(&home));
        assert!(names.contains("ll"));
        std::fs::remove_dir_all(&home).ok();
    }
}
