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
//! A PowerShell shell (`pwsh.exe`, `…\powershell.exe`, a bare `pwsh`) takes the
//! other branch: its profiles are **absolute** paths, under the `Documents`
//! *known folder* (`dirs::document_dir()`, so a OneDrive-redirected or
//! localized folder is right, unlike a `home/Documents` join) and under the
//! machine-wide AllUsers roots `%ProgramFiles%` and `%SystemRoot%`, which are
//! read best-effort — that is where corporate aliases live (task 118). One
//! parser then reads both dialects: `names_in` and `learn` recognise the POSIX
//! shapes (`alias name=value`, `name() {`, `function name {`) and the
//! PowerShell ones (`Set-Alias`/`New-Alias` and their `sal`/`nal` aliases,
//! `function`, `filter`). PowerShell is case-insensitive, so its keywords are
//! matched without regard to case; the POSIX keywords stay case-sensitive.
//!
//! Over-approximation is harmless: a name collected from a conditional branch
//! that did not run still routes to the shell, and the shell's own error is
//! caught by the `command not found` (127) seam, which sends the line to the
//! assistant. Under-approximation is the bug this module fixes. The same rule
//! settles the two PowerShell cases this parser deliberately does not honour: a
//! `Remove-Alias` (or a `-Option ReadOnly` a user undid by hand) leaves the name
//! in the set, because a stale name costs one shell error the seam recovers
//! while a name that is wrongly taken away sends the user's alias to the
//! assistant.
//!
//! Known limits, all of which end at the seam rather than at a wrong answer:
//! a name created by `Import-Module`, or by a `Set-Alias` inside a script this
//! module cannot see, is not discovered; a definition on a single line inside a
//! PowerShell block (`if ($x) { Set-Alias ll ls }`) is not recognised, because
//! a statement boundary is a line start or `;`; PowerShell Core's Unix profile
//! (`~/.config/powershell/…`) is not read, since the profile layout here is
//! Windows'; and the `cmd.exe` fallback of `terminal::pty::shell` still reads
//! the bash list (it has no alias file of its own).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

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

/// The directory each PowerShell edition keeps its profile in, under
/// `Documents`: PowerShell 7, then Windows PowerShell 5.1.
const POWERSHELL_DOCUMENT_DIRS: &[&str] = &["PowerShell", "WindowsPowerShell"];

/// The profile files PowerShell reads from a profile directory
/// (`CurrentUserAllHosts`, then `CurrentUserCurrentHost`).
const POWERSHELL_PROFILE_FILES: &[&str] = &["Microsoft.PowerShell_profile.ps1", "profile.ps1"];

/// The `Set-Alias`/`New-Alias` parameters that take **no** argument. Every
/// other parameter takes one, and an argument is never a name.
const POWERSHELL_SWITCHES: [&str; 4] = ["-force", "-passthru", "-whatif", "-confirm"];

/// Collect the alias and function names the spawned `shell` would define: the
/// rc files under `home` for the POSIX shells, the profiles for PowerShell.
///
/// Missing or unreadable files are skipped silently: this is a routing aid,
/// never a reason to fail startup. PowerShell's profiles are absolute, so they
/// are read whether or not a `home` was passed.
#[must_use]
pub fn names(shell: &str, home: Option<&Path>) -> HashSet<String> {
    if is_powershell(shell) {
        return names_in_files(&powershell_profile_paths());
    }
    let Some(home) = home else {
        return HashSet::new();
    };
    let files: Vec<PathBuf> = rc_files(shell)
        .iter()
        .map(|relative| home.join(relative))
        .collect();
    names_in_files(&files)
}

/// The rc files read for `shell` (relative to `$HOME`).
///
/// The name is matched loosely (`/usr/bin/zsh`, `zsh`, a `zsh` symlink) and an
/// unrecognised shell falls back to the bash list. PowerShell keeps its own
/// absolute list — see [`powershell_profiles`] — so this function stays exactly
/// what it was for the POSIX shells.
#[must_use]
pub fn rc_files(shell: &str) -> &'static [&'static str] {
    let name = shell_name(shell);
    if name.contains("zsh") {
        ZSH_FILES
    } else if name.contains("fish") {
        FISH_FILES
    } else {
        BASH_FILES
    }
}

/// Whether `shell` is a PowerShell (`pwsh.exe`, `…\powershell.exe`, or a bare
/// `pwsh`).
///
/// Matched on the file name, the way [`rc_files`] matches `zsh` and `fish`, and
/// without regard to case because Windows spells the executable both ways
/// (`powershell.exe`, `PowerShell.EXE`).
#[must_use]
pub fn is_powershell(shell: &str) -> bool {
    let name = shell_name(shell).to_ascii_lowercase();
    name.contains("powershell") || name.contains("pwsh")
}

/// The file name of a shell path, or the whole string when it has no file name.
fn shell_name(shell: &str) -> &str {
    Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
}

/// The candidate PowerShell profile paths under `documents`,
/// `program_files` and `system_root`, in the order PowerShell reads them:
/// the machine-wide AllUsers profiles first, then the user's.
///
/// Pure and injected — [`powershell_profile_paths`] resolves the three bases on
/// this machine — so the layout is unit-tested without reading a real
/// `$PROFILE`. A base that is `None` contributes no paths, which keeps the
/// AllUsers profiles best-effort: they are read only where the environment
/// variables exist.
#[must_use]
pub fn powershell_profiles(
    documents: Option<&Path>,
    program_files: Option<&Path>,
    system_root: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    // AllUsersAllHosts: PowerShell 7 (`%ProgramFiles%\PowerShell\7`) …
    if let Some(program_files) = program_files {
        paths.push(
            program_files
                .join("PowerShell")
                .join("7")
                .join("profile.ps1"),
        );
    }
    // … and Windows PowerShell 5.1, which always lives under `%SystemRoot%`.
    if let Some(system_root) = system_root {
        paths.push(
            system_root
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("profile.ps1"),
        );
    }
    // CurrentUserAllHosts and CurrentUserCurrentHost, for both editions.
    if let Some(documents) = documents {
        for directory in POWERSHELL_DOCUMENT_DIRS {
            for file in POWERSHELL_PROFILE_FILES {
                paths.push(documents.join(directory).join(file));
            }
        }
    }
    paths
}

/// The PowerShell profile paths of this machine: the platform half of
/// [`powershell_profiles`].
///
/// `Documents` comes from the `dirs` crate — the Windows *known folder*, so a
/// OneDrive-redirected or localized `Documents` resolves correctly — and the
/// AllUsers roots from the environment variables PowerShell itself uses.
#[must_use]
fn powershell_profile_paths() -> Vec<PathBuf> {
    powershell_profiles(
        dirs::document_dir().as_deref(),
        env_path("ProgramFiles").as_deref(),
        env_path("SystemRoot").as_deref(),
    )
}

/// A non-empty environment variable as a path. The lookup is case-insensitive
/// on Windows, where `ProgramFiles` and `SystemRoot` are the usual spellings.
fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Collect the names defined in whichever of `paths` exist.
fn names_in_files(paths: &[PathBuf]) -> HashSet<String> {
    let mut names = HashSet::new();
    for path in paths {
        if let Ok(contents) = std::fs::read_to_string(path) {
            names.extend(names_in(&contents));
        }
    }
    names
}

/// Collect the alias and function names defined in one rc file's (or profile's)
/// contents.
///
/// The parser is deliberately lexical and reads both dialects in one pass. The
/// POSIX shapes: `alias name=value` (several per line, quoted values with
/// spaces, `alias -g`), `unalias name`/`-a`, and the three
/// function-definition shapes (`name() {`, `name () {`, `function name {`).
/// The PowerShell shapes: `Set-Alias`/`New-Alias` and their `sal`/`nal`
/// aliases, and `function`/`filter` with a scope prefix, an argument list or
/// neither. Anything else is ignored. It does not evaluate the file, so a
/// definition inside an untaken `if` counts — see the module docs for why
/// over-approximation is safe.
#[must_use]
pub fn names_in(contents: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for line in logical_lines(contents) {
        learn(&line, &mut names);
    }
    names
}

/// Learn the definitions a line typed *during* the session just made, so an
/// `alias` (or a `Set-Alias`) the user creates at the prompt behaves like one
/// from the rc file on the next invocation.
///
/// The line has already been routed (an `alias` line is a shell built-in, so
/// the shell gets it); this only keeps the router's set in step with what the
/// shell is about to define.
pub fn learn(line: &str, names: &mut HashSet<String>) {
    let tokens = tokens(line);
    let mut index = 0;
    while index < tokens.len() {
        // Only a statement's first word defines or removes a name:
        // `echo alias x=y` and `Write-Host "Set-Alias x y"` are text, not
        // definitions.
        let at_start = index == 0 || tokens[index - 1] == ";";
        match (tokens[index].as_str(), at_start) {
            ("alias", true) => index = alias_names(&tokens, index, names),
            ("unalias", true) => index = unalias_names(&tokens, index, names),
            (word, true) if is_set_alias(word) => index = set_alias_names(&tokens, index, names),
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

/// Whether `word` opens a PowerShell alias definition: `Set-Alias`,
/// `New-Alias`, or their own aliases `sal` and `nal`.
///
/// PowerShell is case-insensitive, so this match is too.
fn is_set_alias(word: &str) -> bool {
    word.eq_ignore_ascii_case("set-alias")
        || word.eq_ignore_ascii_case("new-alias")
        || word.eq_ignore_ascii_case("sal")
        || word.eq_ignore_ascii_case("nal")
}

/// Read the name from a PowerShell `Set-Alias`/`New-Alias` statement starting
/// at `at`; returns the index after the statement's arguments.
///
/// The name is `-Name`'s argument or the first positional one, in either order
/// (`Set-Alias ll Get-ChildItem`, `Set-Alias -Name ll -Value ls`,
/// `sal -Value ls ll`); every other parameter is skipped together with its
/// argument, since a parameter's value is never a name. A `-Name:x` parameter
/// carries its argument in the same token.
///
/// `Remove-Alias` is deliberately not recognised and `-Option ReadOnly` is
/// ignored: keeping a stale name costs one shell error the 127 seam recovers,
/// while dropping a live one sends the user's alias to the assistant (DC-067
/// and task 118's open question).
fn set_alias_names(tokens: &[String], at: usize, names: &mut HashSet<String>) -> usize {
    let mut index = at + 1;
    let mut seen_name = false;
    while index < tokens.len() && tokens[index] != ";" {
        let token = tokens[index].as_str();
        if token.starts_with('-') && token.len() > 1 {
            let (parameter, inline) = match token.split_once(':') {
                Some((parameter, value)) => (parameter, Some(value)),
                None => (token, None),
            };
            if parameter.eq_ignore_ascii_case("-name") {
                let name = inline.or_else(|| tokens.get(index + 1).map(String::as_str));
                seen_name = true;
                if let Some(name) = name {
                    insert_name(declared_name(name), names);
                }
                index += if inline.is_some() { 1 } else { 2 };
                continue;
            }
            let switch = POWERSHELL_SWITCHES
                .iter()
                .any(|known| parameter.eq_ignore_ascii_case(known));
            index += if switch || inline.is_some() { 1 } else { 2 };
            continue;
        }
        if !seen_name {
            seen_name = true;
            insert_name(declared_name(token), names);
        }
        index += 1;
    }
    index
}

/// The bare name a definition declares: without the argument list a PowerShell
/// function may carry (`ll($a)`), without the quotes a legal statement may use
/// (`"ll"`), and without a scope prefix (see [`strip_scope`]).
fn declared_name(raw: &str) -> &str {
    let name = raw.split('(').next().unwrap_or(raw);
    let unquoted = name
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .or_else(|| {
            name.strip_prefix('\'')
                .and_then(|inner| inner.strip_suffix('\''))
        })
        .unwrap_or(name);
    strip_scope(unquoted)
}

/// The scope prefixes PowerShell puts in front of a defined name
/// (`function global:ll`), the only colons a PowerShell name may carry.
const POWERSHELL_SCOPES: [&str; 4] = ["global", "local", "script", "private"];

/// Strip a PowerShell scope prefix (`global:ll`, `script:ll`): the router
/// matches the plain word the user types at the prompt.
///
/// Only the four scopes above are stripped. A POSIX function name may legally
/// contain a colon (`function git:status`), so an unknown prefix is left exactly
/// as it was rather than guessed away.
fn strip_scope(name: &str) -> &str {
    match name.split_once(':') {
        Some((scope, rest))
            if !rest.is_empty()
                && POWERSHELL_SCOPES
                    .iter()
                    .any(|known| scope.eq_ignore_ascii_case(known)) =>
        {
            rest
        }
        _ => name,
    }
}

/// Insert the name from a function-definition line, if it has one.
fn function_name(tokens: &[String], names: &mut HashSet<String>) {
    let Some(first) = tokens.first() else {
        return;
    };
    // PowerShell's `function` and `filter`, both case-insensitive there:
    // `function name {`, `function global:name {`, `function name() {`,
    // `filter name {`. As for bash, the body's opening brace is required, so
    // `function of time` (prose) adds nothing.
    if first.eq_ignore_ascii_case("function") || first.eq_ignore_ascii_case("filter") {
        if let Some(raw) = tokens.get(1) {
            let defined = raw.contains('(') || tokens.get(2).map(String::as_str) == Some("{");
            if defined {
                insert_name(declared_name(raw), names);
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

    #[test]
    fn powershell_alias_shapes_are_learned() {
        let cases = [
            ("Set-Alias ll Get-ChildItem", "ll"),
            ("Set-Alias -Name ll -Value Get-ChildItem", "ll"),
            ("Set-Alias -Value Get-ChildItem -Name ll", "ll"),
            ("Set-Alias -Name:ll -Value Get-ChildItem", "ll"),
            ("Set-Alias ll -Value Get-ChildItem", "ll"),
            ("Set-Alias -Force ll Get-ChildItem", "ll"),
            (
                "Set-Alias -Scope Global -Name ll -Value Get-ChildItem",
                "ll",
            ),
            (
                "New-Alias -Name ll -Value Get-ChildItem -Description 'list'",
                "ll",
            ),
            ("sal ll Get-ChildItem", "ll"),
            ("nal -Name ll -Value Get-ChildItem", "ll"),
            ("set-alias LL Get-ChildItem", "LL"),
            ("SET-ALIAS -name ll -value Get-ChildItem", "ll"),
            ("Set-Alias -Name 'll' -Value Get-ChildItem", "ll"),
            ("Set-Alias -Name global:ll -Value Get-ChildItem", "ll"),
        ];
        for (line, expected) in cases {
            let names = names_in(line);
            assert!(names.contains(expected), "{line}: {names:?}");
        }
    }

    #[test]
    fn the_alias_value_is_not_a_name() {
        // The value is another command, not an alias: at most the name is read.
        assert_eq!(
            names_in("Set-Alias ll Get-ChildItem"),
            HashSet::from(["ll".to_owned()])
        );
        assert_eq!(
            names_in("sal grep Select-String"),
            HashSet::from(["grep".to_owned()])
        );
    }

    #[test]
    fn powershell_functions_and_filters_are_learned() {
        let cases = [
            ("function ll { Get-ChildItem }", "ll"),
            ("function global:ll { Get-ChildItem }", "ll"),
            ("function ll() { Get-ChildItem }", "ll"),
            ("function Get-Thing($Path) { $Path }", "Get-Thing"),
            ("filter upper { $_.ToUpper() }", "upper"),
            ("Function Show-Args { }", "Show-Args"),
        ];
        for (line, expected) in cases {
            let names = names_in(line);
            assert!(names.contains(expected), "{line}: {names:?}");
        }
    }

    #[test]
    fn powershell_comments_strings_and_prose_are_ignored() {
        let contents = "\
# Set-Alias nope Get-ChildItem
Write-Host \"Set-Alias no Get-ChildItem\"
Set-Alias yes Get-ChildItem # trailing
echo Set-Alias nope Get-ChildItem
\"Set-Alias never Get-ChildItem\"
function of time
";
        assert_eq!(names_in(contents), HashSet::from(["yes".to_owned()]));
    }

    #[test]
    fn remove_alias_is_left_to_the_seam() {
        // Task 118's open question: an over-approximation keeps the name, so a
        // stale one costs a shell error the 127 seam recovers.
        let names = names_in("Set-Alias ll Get-ChildItem\nRemove-Alias ll\n");
        assert!(names.contains("ll"), "{names:?}");
        // The removal itself defines nothing (and `-Option ReadOnly` is not
        // honoured either: the definition still counts).
        assert!(names_in("Remove-Alias ll").is_empty());
        assert!(names_in("Set-Alias -Option ReadOnly ll Get-ChildItem").contains("ll"));
    }

    #[test]
    fn one_parser_reads_both_dialects() {
        let names = names_in(
            "alias ll='eza -lh'\nfunction mkcd { mkdir -p \"$1\"; }\n\
             Set-Alias gs Get-GitStatus\nfunction prompt { 'x' }\n",
        );
        for name in ["ll", "mkcd", "gs", "prompt"] {
            assert!(names.contains(name), "{name}: {names:?}");
        }
    }

    #[test]
    fn a_posix_name_with_a_colon_is_left_alone() {
        // Only PowerShell's four scopes are stripped: a bash function named
        // `git:status` is a name, not a scope prefix, so the POSIX result is
        // exactly what it was before task 118.
        let names = names_in("function git:status { true; }");
        assert!(names.contains("git:status"), "{names:?}");
        assert!(!names.contains("status"), "{names:?}");
    }

    #[test]
    fn learn_tracks_powershell_definitions_typed_at_the_prompt() {
        let mut names = HashSet::new();
        learn("Set-Alias ll Get-ChildItem", &mut names);
        assert!(names.contains("ll"), "{names:?}");
        learn("function gs { git status }", &mut names);
        assert!(names.contains("gs"), "{names:?}");
        learn("Write-Host \"Set-Alias no Get-ChildItem\"", &mut names);
        assert!(!names.contains("no"), "{names:?}");
    }

    #[test]
    fn powershell_shells_are_recognised_by_name() {
        for shell in [
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            "powershell",
            "pwsh",
            "PowerShell.EXE",
        ] {
            assert!(is_powershell(shell), "{shell} is PowerShell");
        }
        for shell in [
            "/bin/bash",
            "/usr/bin/zsh",
            "/usr/local/bin/fish",
            "cmd.exe",
            "",
        ] {
            assert!(!is_powershell(shell), "{shell} is not PowerShell");
        }
        // The POSIX file lists are untouched: a Windows shell path still falls
        // into the bash branch of `rc_files` (DC-098).
        assert_eq!(
            rc_files(r"C:\Program Files\PowerShell\7\pwsh.exe")[0],
            ".bashrc"
        );
    }

    #[test]
    fn powershell_profiles_cover_both_editions_and_the_all_users_roots() {
        let paths = powershell_profiles(
            Some(Path::new("/documents")),
            Some(Path::new("/program-files")),
            Some(Path::new("/system-root")),
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/program-files/PowerShell/7/profile.ps1"),
                PathBuf::from("/system-root/System32/WindowsPowerShell/v1.0/profile.ps1"),
                PathBuf::from("/documents/PowerShell/Microsoft.PowerShell_profile.ps1"),
                PathBuf::from("/documents/PowerShell/profile.ps1"),
                PathBuf::from("/documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1"),
                PathBuf::from("/documents/WindowsPowerShell/profile.ps1"),
            ]
        );
    }

    #[test]
    fn a_missing_base_contributes_no_paths() {
        assert!(powershell_profiles(None, None, None).is_empty());
        assert_eq!(
            powershell_profiles(Some(Path::new("/documents")), None, None).len(),
            4
        );
    }

    #[cfg(windows)]
    #[test]
    fn powershell_profiles_are_windows_paths() {
        let documents = Path::new(r"C:\Users\user\OneDrive\Documents");
        let paths = powershell_profiles(
            Some(documents),
            Some(Path::new(r"C:\Program Files")),
            Some(Path::new(r"C:\Windows")),
        );
        for expected in [
            r"C:\Program Files\PowerShell\7\profile.ps1",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\profile.ps1",
            r"C:\Users\user\OneDrive\Documents\PowerShell\Microsoft.PowerShell_profile.ps1",
            r"C:\Users\user\OneDrive\Documents\PowerShell\profile.ps1",
            r"C:\Users\user\OneDrive\Documents\WindowsPowerShell\Microsoft.PowerShell_profile.ps1",
            r"C:\Users\user\OneDrive\Documents\WindowsPowerShell\profile.ps1",
        ] {
            assert!(
                paths.contains(&PathBuf::from(expected)),
                "{expected}: {paths:?}"
            );
        }
    }

    #[test]
    fn a_profile_alias_routes_to_the_shell() {
        // The plan's step 3: a profile under an injected `Documents` directory
        // (never the real one) defines the names, and the router sends them to
        // the shell instead of the assistant.
        let base = std::env::temp_dir().join(format!("basher-ps-profile-{}", std::process::id()));
        let documents = base.join("Documents");
        std::fs::create_dir_all(documents.join("PowerShell")).unwrap();
        std::fs::write(
            documents
                .join("PowerShell")
                .join("Microsoft.PowerShell_profile.ps1"),
            "Set-Alias ll Get-ChildItem\nfunction gs { git status }\n",
        )
        .unwrap();
        let names = names_in_files(&powershell_profiles(Some(&documents), None, None));
        assert!(names.contains("ll") && names.contains("gs"), "{names:?}");
        let is_command = |word: &str| names.contains(word);
        let ctx = crate::input::intent::Context {
            ai_enabled: true,
            after_ai: false,
        };
        for line in ["ll -la", "gs main"] {
            assert_eq!(
                crate::input::intent::route(line, &is_command, ctx),
                crate::input::intent::Route::Shell,
                "{line}"
            );
        }
        std::fs::remove_dir_all(&base).ok();
    }
}
