//! Heuristic command-line analysis for snapshot tracking (task card 013;
//! statement splitting and in-place editors: task card 076, DC-065;
//! transparent wrappers and the remaining write classes: task card 077,
//! DC-103).
//!
//! v1 is a *heuristic by command class*: a quote-aware tokenizer extracts
//! the arguments of a small set of destructive command classes (rm, mv,
//! cp, truncate, shred, tee, `ln -sf`, nano/vim/vi/joe/micro/`emacs -nw`,
//! the in-place editors `sed -i` / `perl -i` / `ex`, and `patch`) plus the
//! `>` / `>>` redirect targets and `dd`'s `of=` operands. Command wrappers
//! are seen through (task 077): `sudo rm f`, `env FOO=1 rm f`,
//! `timeout 5 rm f` and `sh -c 'rm f'` are analyzed as the command each
//! wraps. Nothing is ever executed to figure out what a command does — the
//! one exception is the *bounded* read of a `patch` diff file for the names
//! it carries (the single sanctioned filesystem read, DC-103).
//!
//! Honesty rules (documented, not failures):
//! - The line is first cut into **statements** at every unquoted `;`, `&`,
//!   `|`, `(`, `)`, backtick and newline; each statement is analyzed on its
//!   own and the targets are unioned. A pipeline segment's redirect is a
//!   real write, so `cat f | grep x > out.txt` tracks `out.txt` and
//!   `rm a.txt && rm b.txt` tracks both.
//! - A **heredoc body** (`<< 'EOF'` … `EOF`) is data, not commands, and is
//!   skipped whole: `cat >> notes.txt << 'EOF'` tracks `notes.txt` even
//!   when the body is a shell script full of `;` and `|`.
//! - Leading shell **keywords** (`then`, `do`, `{`, `time`, …) are stepped
//!   over, so `if x; then rm f; fi` still tracks `f`.
//! - **Command wrappers are transparent** (task 077, DC-103): `sudo`,
//!   `env`, `nice`, `ionice`, `nohup`, `timeout`, `stdbuf`, `command`,
//!   `builtin`, `exec`, `doas`, `runuser`, `su`, `systemd-run`,
//!   `docker exec` and `flatpak run` step over their own options and their
//!   leading positionals, then recurse into the command they wrap
//!   (`sudo -u alice rm f` tracks `f`). `command -v`/`-V` is a query, not a
//!   run, so nothing is recursed into.
//! - **A `-c`/`eval` string is re-planned** exactly as the shell would run
//!   it (`sh -c 'rm f'`, `bash -c "rm $f"`, `eval 'rm f'`), with the same
//!   expansion rules; the recursion is depth-bounded.
//! - Unquoted glob characters (`* ? [`) in a path token make that token
//!   untracked.
//! - `$VARS` are expanded from the process environment only when *every*
//!   reference resolves; anything exotic (`$?`, `$$`, `$(`, unset vars)
//!   makes the token untracked.
//! - `~` expands to the platform home directory (`$HOME` on unix,
//!   `USERPROFILE` on Windows); `~user` is untracked.
//! - [`Plan::untracked`] is the **honesty flag**: true when the line is not
//!   fully understood — it could not be cut into statements at all (an
//!   unterminated quote or a heredoc whose delimiter never appears, a line
//!   the shell never runs, for which nothing is claimed), *or* a
//!   statement's targets cannot be known (`xargs rm`, `rm $(cat list)`,
//!   `find … -delete`, a `patch` whose diff is on stdin). A **mixed** line
//!   still snapshots the targets it *can* determine (`rm a.txt; xargs rm`
//!   snapshots `a.txt`).
//! - Sinks are never tracked: `/dev/null` and other character/block devices
//!   are dropped by `Journal::snapshot_tracked` (task 077, DC-103), so
//!   `echo x > /dev/null` leaves no undo-list noise.
//!
//! Known gaps (deliberately not guessed at): a **backtick** command
//! substitution read as an argument (`rm \`cat list\``) — only a `$(…)`
//! leaves the trailing-`$` remnant this module can see; `env -S '…'` and
//! `flatpak run --command=…`, whose payload is a string the wrapper does
//! not hand over with `-c`; and a script *file* run by a shell
//! (`sh script.sh`), whose contents this module deliberately does not read
//! (it reports such a run as unknowable instead).

use std::io::Read;
use std::path::{Path, PathBuf};

/// A file a command may destroy or overwrite (path resolved against the
/// working directory), with its privacy classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracked {
    pub path: PathBuf,
    /// Privacy exclusion: the name is journaled, the content is never stored.
    pub redact: bool,
}

/// The outcome of analyzing one command line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub tracked: Vec<Tracked>,
    /// The honesty flag: true when the line is not fully understood — it
    /// could not be cut into statements at all, or a statement's targets
    /// cannot be known (`xargs rm`, `rm $(…)`, `find -delete`, a `patch`
    /// whose diff is on stdin). No new surface (task 077, DC-103).
    pub untracked: bool,
    /// Private (task 077, DC-103): the line could not be cut into
    /// statements at all — an unterminated quote, or a heredoc whose
    /// delimiter never appears — so the shell never runs it. Only such a
    /// line claims nothing; the public `untracked` deliberately folds this
    /// distinction together with "a target is unknowable".
    unparsable: bool,
}

impl Plan {
    /// Whether the plan claims nothing at all, because the shell never runs
    /// the line (an unparsable one). The internal half of the honesty flag
    /// that [`Plan::untracked`] keeps out of the public surface (DC-103).
    #[must_use]
    pub fn claims_nothing(&self) -> bool {
        self.unparsable
    }
}

/// Analyze `line` (running in `cwd`, if known) and report which files to
/// snapshot.
#[must_use]
pub fn plan(line: &str, cwd: Option<&Path>) -> Plan {
    plan_depth(line, cwd, 0)
}

/// [`plan`] with a recursion depth (task 077, DC-103): a wrapper's `-c`
/// string is re-planned one level deeper, bounded by
/// [`MAX_ANALYZE_DEPTH`] so `sh -c "sh -c …"` terminates.
fn plan_depth(line: &str, cwd: Option<&Path>, depth: usize) -> Plan {
    let (statements, unparsable) = split_statements(line);
    let mut tracked: Vec<Tracked> = Vec::new();
    let mut unknowable = false;
    for statement in statements {
        let (tokens, _) = tokenize(&statement);
        let analysis = analyze_depth(&tokens, cwd, depth);
        unknowable = unknowable || analysis.unknowable;
        for hit in analysis.tracked {
            if !tracked.iter().any(|seen| seen.path == hit.path) {
                tracked.push(hit);
            }
        }
    }
    Plan {
        tracked,
        untracked: unparsable || unknowable,
        unparsable,
    }
}

/// Shell keywords that may open a statement without being the command.
const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "while", "until", "for", "do", "done", "case", "esac",
    "in", "select", "function", "time", "!", "{", "}",
];

/// The recursion bound for wrapper unwrapping and `-c`/`eval` string
/// re-planning (task 077, DC-103): small, so a self-referential string like
/// `sh -c "sh -c \"…\""` terminates deterministically.
const MAX_ANALYZE_DEPTH: usize = 8;

/// The bound on the one sanctioned filesystem read: the bytes of a `patch`
/// diff file this module will read for the names it carries (DC-103).
const PATCH_DIFF_MAX_BYTES: u64 = 256 * 1024;

/// What a command's option tokens said.
#[derive(Debug, Default, Clone, Copy)]
struct Flags {
    /// A flag containing `f` (`rm -f`, `ln -sf`).
    force: bool,
    /// `emacs -nw` (the plain form writes backup files around the target).
    nw: bool,
    /// `sed -i` / `perl -i`: the command edits its arguments in place.
    in_place: bool,
    /// The program text came through `-e` / `-f`, so no positional argument
    /// is a program.
    script_inline: bool,
}

/// Cut `line` into statements at every unquoted separator, dropping heredoc
/// bodies. The second value is true when the line could not be cut at all
/// (an unterminated quote, or a heredoc whose delimiter never appears).
fn split_statements(line: &str) -> (Vec<String>, bool) {
    let chars: Vec<char> = line.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut unparsable = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            current.push(c);
            i += 1;
            continue;
        }
        if in_double {
            if c == '\\' {
                current.push(c);
                if let Some(&next) = chars.get(i + 1) {
                    current.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if c == '"' {
                in_double = false;
            }
            current.push(c);
            i += 1;
            continue;
        }
        match c {
            '\'' => {
                in_single = true;
                current.push(c);
                i += 1;
            }
            '"' => {
                in_double = true;
                current.push(c);
                i += 1;
            }
            '\\' => {
                current.push(c);
                if let Some(&next) = chars.get(i + 1) {
                    current.push(next);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            // Separators: a new statement starts here. `&&`, `||`, `;;` and
            // `&` just leave empty statements behind (dropped on push).
            ';' | '&' | '|' | '(' | ')' | '`' | '\n' => {
                push_statement(&mut out, &mut current);
                i += 1;
            }
            // A heredoc: `<<DELIM` / `<<-DELIM` / `<< 'DELIM'`. The body is
            // data for the command, never statements — skip it whole.
            '<' if chars.get(i + 1) == Some(&'<') => {
                current.push('<');
                current.push('<');
                i += 2;
                let strip_tabs = chars.get(i) == Some(&'-');
                if strip_tabs {
                    current.push('-');
                    i += 1;
                }
                while matches!(chars.get(i), Some(' ' | '\t')) {
                    i += 1;
                }
                let mut delimiter = String::new();
                if matches!(chars.get(i), Some('\'' | '"')) {
                    let quote = chars[i];
                    i += 1;
                    while i < chars.len() && chars[i] != quote {
                        delimiter.push(chars[i]);
                        i += 1;
                    }
                    if i < chars.len() {
                        i += 1;
                    }
                } else {
                    while i < chars.len() && !chars[i].is_whitespace() {
                        delimiter.push(chars[i]);
                        i += 1;
                    }
                }
                let word = delimiter
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
                if !word {
                    // `<<<` (a here-string) or `<<` with nothing usable: not
                    // a heredoc, so nothing to skip.
                    continue;
                }
                // Rest of the command line (a `; tail -1 …` may follow the
                // delimiter) …
                while i < chars.len() && chars[i] != '\n' {
                    current.push(chars[i]);
                    i += 1;
                }
                push_statement(&mut out, &mut current);
                // … then the body, up to the delimiter line.
                if i < chars.len() {
                    i += 1;
                }
                let mut terminated = false;
                while i < chars.len() {
                    let start = i;
                    let mut end = i;
                    while end < chars.len() && chars[end] != '\n' {
                        end += 1;
                    }
                    let body: String = if strip_tabs {
                        chars[start..end]
                            .iter()
                            .skip_while(|c| **c == '\t')
                            .collect()
                    } else {
                        chars[start..end].iter().collect()
                    };
                    i = if end < chars.len() { end + 1 } else { end };
                    if body.trim_end() == delimiter {
                        terminated = true;
                        break;
                    }
                }
                if !terminated {
                    unparsable = true;
                }
            }
            _ => {
                current.push(c);
                i += 1;
            }
        }
    }
    if in_single || in_double {
        unparsable = true;
    }
    push_statement(&mut out, &mut current);
    (out, unparsable)
}

fn push_statement(out: &mut Vec<String>, current: &mut String) {
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    current.clear();
}

/// One statement's targets, and whether they could all be determined
/// (task 077, DC-103).
#[derive(Default)]
struct Analysis {
    tracked: Vec<Tracked>,
    /// True when a target cannot be known (`xargs rm`, `rm $(…)`,
    /// `find -delete`, a `patch` whose diff is on stdin, or a wrapped
    /// command that is itself unknowable).
    unknowable: bool,
}

/// One statement's redirect targets and command-class arguments, with a
/// recursion depth bound for wrappers and `-c`/`eval` strings (DC-103).
fn analyze_depth(tokens: &[String], cwd: Option<&Path>, depth: usize) -> Analysis {
    let mut out = Analysis::default();

    // `then rm f`, `{ rm f`, `time rm f`: the keyword is not the command.
    let mut first = 0;
    while first < tokens.len() && SHELL_KEYWORDS.contains(&tokens[first].as_str()) {
        first += 1;
    }
    let tokens = &tokens[first..];
    if tokens.is_empty() {
        return out;
    }

    // Redirect targets are tracked regardless of the command class
    // (`echo hi > f.txt` truncates f.txt just like `rm f.txt`).
    for (i, tok) in tokens.iter().enumerate() {
        if tok == ">" || tok == ">>" {
            if let Some(next) = tokens.get(i + 1) {
                if next == "<" || next == ">" || next == ">>" {
                    continue;
                }
                if is_substitution_remnant(next) {
                    out.unknowable = true;
                    continue;
                }
                if let Some(expanded) = expand(next) {
                    out.tracked.push(resolve(expanded, cwd));
                }
            }
        }
    }

    // A command wrapper is transparent: recurse into what it runs.
    if depth < MAX_ANALYZE_DEPTH {
        if let Some(inner) = unwrap_wrapper(tokens, cwd, depth) {
            out.tracked.extend(inner.tracked);
            out.unknowable |= inner.unknowable;
            return out;
        }
    }

    // Command class: only simple (non-option) arguments count.
    let command = Path::new(&tokens[0])
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");

    // `xargs rm` / `find … -delete`: the targets come from elsewhere (stdin
    // or a tree walk), so the line is honestly flagged unknowable.
    if streamed_targets_unknowable(command, &tokens[1..]) {
        out.unknowable = true;
        return out;
    }

    // `dd`: only `of=` names a path the command writes (`if=` reads).
    if command == "dd" {
        analyze_dd(&tokens[1..], cwd, &mut out);
        return out;
    }

    // `patch`: the positional operands are targets *and* the diff names
    // files — read it (the one sanctioned filesystem read, DC-103).
    if command == "patch" {
        analyze_patch(&tokens[1..], cwd, &mut out);
        return out;
    }

    let mut flags = Flags::default();
    let mut args = Vec::new();
    let mut skip_next = false;
    for tok in &tokens[1..] {
        if skip_next {
            skip_next = false;
            continue;
        }
        if tok == ">" || tok == ">>" {
            continue; // redirects handled above
        }
        if tok == "<" {
            // An input redirect *reads* its target: skip it whole, or
            // `patch f < d.diff` would track the diff as a write target.
            skip_next = true;
            continue;
        }
        if let Some(body) = tok.strip_prefix('-') {
            if !body.is_empty() {
                // `-f` and `--force` say the same thing; `--flag=value`
                // carries its own value.
                let name = body.trim_start_matches('-');
                let name = name.split('=').next().unwrap_or(name);
                match command {
                    // `truncate -s SIZE file`: the size is not a path.
                    "truncate" if name == "s" => skip_next = true,
                    // `sed -i` writes in place; `-e`/`-f` carry the program,
                    // so the positional arguments are all files.
                    "sed" => {
                        if name.starts_with('i') {
                            flags.in_place = true;
                        }
                        if matches!(name, "e" | "expression" | "f" | "file") {
                            flags.script_inline = true;
                            skip_next = true;
                        }
                    }
                    // `perl -pi` is the in-place form; a cluster ending in
                    // `e` means the *next* token is the program.
                    "perl" => {
                        if perl_in_place(body) {
                            flags.in_place = true;
                        }
                        if body.ends_with('e') {
                            flags.script_inline = true;
                            skip_next = true;
                        }
                    }
                    _ => {}
                }
                if body.contains('f') {
                    flags.force = true;
                }
                if body.contains("nw") {
                    flags.nw = true;
                }
            }
            continue;
        }
        args.push(tok.clone());
    }

    let tracks_args = match command {
        "rm" | "shred" | "mv" | "cp" => true,
        "truncate" => true,
        // `tee` writes (truncating, unless `-a`) every positional file.
        "tee" => true,
        // `ln` only when the link is forced (`ln -sf`); a plain `ln` that
        // refuses to overwrite destroys nothing.
        "ln" => flags.force,
        "nano" | "vim" | "vi" | "joe" | "micro" | "ex" => true,
        // Plain `emacs` writes backup/autosave files around the target, so
        // only `emacs -nw` is tracked.
        "emacs" => flags.nw,
        // The in-place editors (task 076, DC-065) write only when their
        // in-place flag is present, and then the *file* arguments are the
        // targets — the program text is not a path.
        "sed" | "perl" => flags.in_place,
        _ => false,
    };

    if !tracks_args {
        return out;
    }

    let in_place_editor = matches!(command, "sed" | "perl");
    if in_place_editor && !flags.script_inline && !args.is_empty() {
        // The first positional argument is the program (`s/a/b/`).
        args.remove(0);
    }
    for tok in args {
        if in_place_editor && looks_like_a_program(&tok) {
            // A program that leaked in anyway — the BSD form
            // `sed -i SUFFIX 's/…/…/' file`, where the tokenizer cannot see
            // that the suffix and the program were two tokens.
            continue;
        }
        if is_substitution_remnant(&tok) {
            // `rm $(cat list)`: the argument came from a command
            // substitution, so the targets are unknowable from here.
            out.unknowable = true;
            continue;
        }
        if let Some(expanded) = expand(&tok) {
            out.tracked.push(resolve(expanded, cwd));
        }
    }

    out
}

/// How a wrapper hands its payload to the real command (task 077, DC-103).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WrapperPayload {
    /// The remaining tokens are the command (`sudo`, `timeout`, …).
    Remainder,
    /// The value of a flag in `string_flags` is a shell string to re-plan
    /// (`sh -c`); a bare operand is a script *file*, whose contents are not
    /// read — an unknowable run.
    ShellString,
    /// `su -c` / `runuser -c`: without the flag the wrapper starts an
    /// interactive login and runs nothing yet.
    CommandString,
    /// `eval`: the whole remaining argument list is one shell string.
    Joined,
}

/// One command wrapper the classifier sees through (task 077, DC-103). One
/// row encodes: the flags whose value is the next token, the flags that
/// carry the shell string, the flags that turn it into a query, the count
/// of leading positionals to skip, and how the payload is handed over.
struct Wrapper {
    name: &'static str,
    /// A required second token (`docker exec`, `flatpak run`).
    subcommand: Option<&'static str>,
    /// Flags whose value is the next token (`sudo -u alice`).
    value_flags: &'static [&'static str],
    /// Flags carrying the shell string to re-plan (`-c`).
    string_flags: &'static [&'static str],
    /// Flags that make it a query, not a run (`command -v`).
    query_flags: &'static [&'static str],
    /// Leading positional arguments to skip before the command
    /// (`timeout`'s DURATION, `docker exec`'s CONTAINER, …).
    skip_positionals: usize,
    payload: WrapperPayload,
}

impl Wrapper {
    /// A transparent wrapper that recurses into the command it runs.
    const fn transparent(name: &'static str, value_flags: &'static [&'static str]) -> Wrapper {
        Wrapper {
            name,
            subcommand: None,
            value_flags,
            string_flags: &[],
            query_flags: &[],
            skip_positionals: 0,
            payload: WrapperPayload::Remainder,
        }
    }

    /// A shell (`sh -c '…'`); a script operand is not read.
    const fn shell(name: &'static str) -> Wrapper {
        Wrapper {
            name,
            subcommand: None,
            value_flags: &[],
            string_flags: &["c"],
            query_flags: &[],
            skip_positionals: 0,
            payload: WrapperPayload::ShellString,
        }
    }

    /// `su`/`runuser`: a `-c` string, else an interactive login.
    const fn command_string(name: &'static str) -> Wrapper {
        Wrapper {
            name,
            subcommand: None,
            value_flags: &[
                "s",
                "shell",
                "g",
                "group",
                "G",
                "supp-group",
                "u",
                "user",
                "w",
                "whitelist-environment",
            ],
            string_flags: &["c", "command"],
            query_flags: &[],
            skip_positionals: 0,
            payload: WrapperPayload::CommandString,
        }
    }
}

/// The exhaustive wrapper policy table (owner decision, 2026-11-19; DC-103).
const WRAPPERS: &[Wrapper] = &[
    Wrapper::transparent(
        "sudo",
        &[
            "u",
            "user",
            "g",
            "group",
            "h",
            "host",
            "p",
            "prompt",
            "C",
            "close-from",
            "T",
            "command-timeout",
            "r",
            "role",
            "t",
            "type",
            "U",
            "other-user",
            "a",
            "auth-type",
            "D",
            "chdir",
            "R",
            "chroot",
        ],
    ),
    Wrapper::transparent("doas", &["u", "C", "n"]),
    Wrapper::transparent("env", &["u", "unset", "C", "chdir"]),
    Wrapper::transparent("nice", &["n", "adjustment"]),
    Wrapper::transparent("ionice", &["c", "class", "n", "classdata", "p", "pid"]),
    Wrapper::transparent("nohup", &[]),
    Wrapper {
        name: "timeout",
        subcommand: None,
        value_flags: &["s", "signal", "k", "kill-after"],
        string_flags: &[],
        query_flags: &[],
        // The first positional is the DURATION, not the command.
        skip_positionals: 1,
        payload: WrapperPayload::Remainder,
    },
    Wrapper::transparent("stdbuf", &["i", "o", "e", "input", "output", "error"]),
    Wrapper {
        name: "command",
        subcommand: None,
        value_flags: &[],
        string_flags: &[],
        // `command -v`/`-V` ask *where* a command is; they do not run it.
        query_flags: &["v", "V"],
        skip_positionals: 0,
        payload: WrapperPayload::Remainder,
    },
    Wrapper::transparent("builtin", &[]),
    Wrapper::transparent("exec", &["a", "argv0"]),
    Wrapper::shell("sh"),
    Wrapper::shell("bash"),
    Wrapper::shell("zsh"),
    Wrapper::shell("dash"),
    Wrapper::shell("ksh"),
    Wrapper::shell("ash"),
    Wrapper::shell("fish"),
    Wrapper::command_string("su"),
    Wrapper::command_string("runuser"),
    Wrapper::transparent(
        "systemd-run",
        &[
            "p",
            "property",
            "u",
            "unit",
            "E",
            "setenv",
            "t",
            "timer-property",
            "d",
            "description",
            "W",
            "working-directory",
            "M",
            "machine",
            "H",
            "host",
            "C",
            "directory",
        ],
    ),
    Wrapper {
        name: "docker",
        subcommand: Some("exec"),
        value_flags: &[
            "u",
            "user",
            "w",
            "workdir",
            "e",
            "env",
            "env-file",
            "l",
            "label",
            "cidfile",
            "detach-keys",
            "entrypoint",
            "privileged",
        ],
        string_flags: &[],
        query_flags: &[],
        // The first positional is the CONTAINER, not the command.
        skip_positionals: 1,
        payload: WrapperPayload::Remainder,
    },
    Wrapper {
        name: "flatpak",
        subcommand: Some("run"),
        value_flags: &[],
        string_flags: &[],
        query_flags: &[],
        // The first positional is the APP id, not the command.
        skip_positionals: 1,
        payload: WrapperPayload::Remainder,
    },
    Wrapper {
        name: "eval",
        subcommand: None,
        value_flags: &[],
        string_flags: &[],
        query_flags: &[],
        skip_positionals: 0,
        payload: WrapperPayload::Joined,
    },
];

/// What a wrapper hands to the command it runs (task 077, DC-103): a shell
/// string to re-plan (`sh -c '…'`), the command tokens themselves
/// (`sudo rm f`), an unread script operand (`sh script.sh`), or nothing
/// runnable at all (`sudo -v`, `command -v NAME`).
enum Wrapped<'a> {
    String(String),
    Tokens(&'a [String]),
    Unknowable,
    Nothing,
}

/// If `tokens` starts with a wrapper, say what the wrapper runs (task 077,
/// DC-103); `None` when it is not a wrapper. One walk, shared by the
/// snapshot planner ([`unwrap_wrapper`]) and the restore classifier
/// ([`is_delete`]), so the wrapper policy lives in exactly one place.
fn unwrap_tokens(tokens: &[String]) -> Option<Wrapped<'_>> {
    let name = Path::new(&tokens[0])
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let spec = WRAPPERS.iter().find(|w| w.name == name)?;
    let mut rest = &tokens[1..];
    if let Some(subcommand) = spec.subcommand {
        if rest.first().map(String::as_str) != Some(subcommand) {
            return None;
        }
        rest = &rest[1..];
    }

    match spec.payload {
        // `eval`: the whole remaining argument list is one string.
        WrapperPayload::Joined => return Some(Wrapped::String(rest.join(" "))),
        WrapperPayload::ShellString | WrapperPayload::CommandString => {
            if let Some(value) = string_flag_value(rest, spec) {
                return Some(Wrapped::String(value));
            }
            // No `-c`: a shell runs the script operand it was given (whose
            // contents are not read) — an unknowable run. `su`/`runuser`
            // falls through instead: a plain operand is an interactive
            // login, but `runuser -u u -- cmd` runs `cmd` directly.
            if spec.payload == WrapperPayload::ShellString {
                return Some(
                    if rest
                        .iter()
                        .any(|t| !t.starts_with('-') && !is_assignment(t))
                    {
                        Wrapped::Unknowable
                    } else {
                        Wrapped::Nothing
                    },
                );
            }
        }
        WrapperPayload::Remainder => {}
    }

    // Walk the wrapper's own options and skipped positionals; the command
    // is what remains.
    let mut i = 0;
    let mut skipped = 0usize;
    while i < rest.len() {
        let tok = &rest[i];
        if tok == "--" {
            i += 1; // end of options: the next token is the command
            break;
        }
        if is_assignment(tok) {
            i += 1;
            continue;
        }
        let Some(body) = tok.strip_prefix('-') else {
            if skipped < spec.skip_positionals {
                skipped += 1;
                i += 1;
                continue;
            }
            break;
        };
        if body.is_empty() {
            break; // a lone `-` is an operand (e.g. `su -`)
        }
        let head = body.trim_start_matches('-');
        let (flag, inline) = match head.split_once('=') {
            Some((f, _)) => (f, true),
            None => (head, false),
        };
        if spec.query_flags.contains(&flag) {
            // `command -v NAME` is a query, not a run.
            return Some(Wrapped::Nothing);
        }
        if !inline && spec.value_flags.contains(&flag) {
            i += 2; // the flag and its value
            continue;
        }
        i += 1;
    }

    if i >= rest.len() {
        // No wrapped command (e.g. `sudo -v`): nothing to recurse into.
        return Some(Wrapped::Nothing);
    }
    Some(Wrapped::Tokens(&rest[i..]))
}

/// Analyze the command a wrapper runs ([`unwrap_tokens`]); `None` when
/// `tokens` is not a wrapper (task 077, DC-103).
fn unwrap_wrapper(tokens: &[String], cwd: Option<&Path>, depth: usize) -> Option<Analysis> {
    let mut out = Analysis::default();
    match unwrap_tokens(tokens)? {
        Wrapped::String(string) => replan_into(&string, cwd, depth, &mut out),
        Wrapped::Tokens(inner_tokens) => {
            let inner = analyze_depth(inner_tokens, cwd, depth + 1);
            out.tracked.extend(inner.tracked);
            out.unknowable |= inner.unknowable;
        }
        Wrapped::Unknowable => out.unknowable = true,
        Wrapped::Nothing => {}
    }
    Some(out)
}

/// The value of a shell-string flag (`-c`/`--command`) among a wrapper's
/// leading options, if present.
fn string_flag_value(rest: &[String], spec: &Wrapper) -> Option<String> {
    let mut i = 0;
    while i < rest.len() {
        let tok = &rest[i];
        let Some(body) = tok.strip_prefix('-') else {
            return None;
        };
        if body.is_empty() {
            return None;
        }
        let head = body.trim_start_matches('-');
        let (flag, inline) = match head.split_once('=') {
            Some((f, value)) => (f, Some(value.to_owned())),
            None => (head, None),
        };
        if spec.string_flags.contains(&flag) {
            return Some(match inline {
                Some(value) => value,
                None => rest.get(i + 1).cloned()?,
            });
        }
        if inline.is_none() && spec.value_flags.contains(&flag) {
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// Re-plan a wrapper's `-c`/`eval` string and merge its targets. A string
/// the shell would never run (unparsable) claims nothing; an unknowable
/// string keeps the flag (task 077, DC-103).
fn replan_into(string: &str, cwd: Option<&Path>, depth: usize, out: &mut Analysis) {
    let inner = plan_depth(string, cwd, depth + 1);
    if inner.unparsable {
        return;
    }
    out.tracked.extend(inner.tracked);
    out.unknowable |= inner.untracked;
}

/// A leading `NAME=value` operand (`env FOO=1 rm f`): an assignment, never
/// a command name, so a wrapper steps over it.
fn is_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A statement cut at `$(` leaves the `$` on the token before the cut: that
/// token is a command substitution's remnant, and the command's targets are
/// unknowable from here (task 077, DC-103).
fn is_substitution_remnant(token: &str) -> bool {
    token == "$" || token.ends_with('$')
}

/// `dd`: `of=VALUE` is the write target; `if=` and every other `key=value`
/// operand is not a path (task 077, DC-103).
fn analyze_dd(args: &[String], cwd: Option<&Path>, out: &mut Analysis) {
    for tok in args {
        if tok == ">" || tok == ">>" || tok == "<" {
            continue; // redirects are handled by the caller
        }
        let Some(value) = tok.strip_prefix("of=") else {
            continue;
        };
        if is_substitution_remnant(value) {
            out.unknowable = true;
            continue;
        }
        if let Some(expanded) = expand(value) {
            out.tracked.push(resolve(expanded, cwd));
        }
    }
}

/// `patch`: its positional operands are the files it writes, *and* the diff
/// names files too. The diff file (`-i`/`--input`, else the second
/// positional) is the one sanctioned read (task 077, DC-103); a diff on
/// stdin leaves its targets unknowable.
fn analyze_patch(args: &[String], cwd: Option<&Path>, out: &mut Analysis) {
    let mut strip: Option<usize> = None;
    let mut input: Option<String> = None;
    let mut positionals: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let tok = args[i].as_str();
        // Redirects: `<` reads its target, `>`/`>>` are handled by the
        // caller — skip the marker and its argument either way.
        if matches!(tok, "<" | ">" | ">>") {
            i += 2;
            continue;
        }
        if let Some(body) = tok.strip_prefix("--") {
            let (flag, inline) = match body.split_once('=') {
                Some((f, value)) => (f, Some(value.to_owned())),
                None => (body, None),
            };
            match flag {
                "input" => input = inline.or_else(|| take_value(args, &mut i)),
                "strip" => {
                    strip = Some(
                        inline
                            .or_else(|| take_value(args, &mut i))
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0),
                    );
                }
                "directory" | "output" | "reject-file" | "basename" => {
                    let _ = take_value(args, &mut i);
                }
                _ => {}
            }
            i += 1;
            continue;
        }
        if let Some(body) = tok.strip_prefix('-') {
            if body.is_empty() {
                i += 1;
                continue;
            }
            let mut chars = body.chars();
            let flag = chars.next().unwrap_or(' ');
            let attached: String = chars.collect();
            match flag {
                // `-p1` / `-p 1`: the strip level.
                'p' => {
                    let value = if attached.is_empty() {
                        take_value(args, &mut i)
                    } else {
                        Some(attached)
                    };
                    strip = Some(value.and_then(|v| v.parse().ok()).unwrap_or(0));
                }
                // `-i FILE` / `-iFILE`: the diff file.
                'i' if attached.is_empty() => {
                    input = take_value(args, &mut i);
                }
                'i' => input = Some(attached),
                // Short flags that take a separate value.
                'd' | 'o' | 'r' | 'D' | 'Y' | 'B' | 'V' | 'z' | 'Z' | 'F' | 'T' => {
                    let _ = take_value(args, &mut i);
                }
                _ => {}
            }
            i += 1;
            continue;
        }
        positionals.push(tok.to_owned());
        i += 1;
    }

    // The first positional is the file to patch.
    if let Some(first) = positionals.first() {
        if is_substitution_remnant(first) {
            out.unknowable = true;
        } else if let Some(expanded) = expand(first) {
            out.tracked.push(resolve(expanded, cwd));
        }
    }

    // The diff: `-i`/`--input`, else the second positional, else stdin.
    let diff_file = input.or_else(|| positionals.get(1).cloned());
    let diff_text = diff_file
        .as_deref()
        .and_then(expand)
        .map(|path| resolve_path(path, cwd))
        .and_then(|path| read_bounded(&path, PATCH_DIFF_MAX_BYTES));
    match diff_text {
        Some(text) => {
            for target in diff_targets(&text, strip.unwrap_or(0)) {
                if let Some(expanded) = expand(&target) {
                    out.tracked.push(resolve(expanded, cwd));
                }
            }
        }
        // The diff is on stdin (or the named file is unreadable): its
        // targets cannot be known.
        None => out.unknowable = true,
    }
}

/// Take the next argument as a flag's value (advancing `i`), if any.
fn take_value(args: &[String], i: &mut usize) -> Option<String> {
    *i += 1;
    args.get(*i).cloned()
}

/// Read at most `cap` bytes of `path` — the one sanctioned filesystem read
/// (task 077, DC-103). `None` when the file cannot be read.
fn read_bounded(path: &Path, cap: u64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(cap).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// The `+++ <path>` targets of a unified diff, with `-pN` stripping and a
/// `/dev/null` (a deletion) skipped (task 077, DC-103).
fn diff_targets(diff: &str, strip: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in diff.lines() {
        let Some(rest) = line.strip_prefix("+++ ") else {
            continue;
        };
        // `+++ b/path/to/file\t<timestamp>`: the path is the first field.
        let path = rest.split_whitespace().next().unwrap_or("");
        if path.is_empty() || path == "/dev/null" {
            continue;
        }
        let path = strip_components(path, strip);
        if !path.is_empty() && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// Strip `n` leading path components (patch's `-pN`). With no `-pN` given
/// (`n` 0) a git diff's `a/`/`b/` prefix is dropped too, so `+++ b/f` names
/// the file the patch writes.
fn strip_components(path: &str, n: usize) -> String {
    let n = if n == 0 && (path.starts_with("a/") || path.starts_with("b/")) {
        1
    } else {
        n
    };
    let mut parts = path.split('/');
    for _ in 0..n {
        if parts.next().is_none() {
            return String::new();
        }
    }
    parts.collect::<Vec<_>>().join("/")
}

/// The command a streamed invocation runs (`xargs rm` → `rm`,
/// `find … -exec rm …` → `rm`), after its own options and value flags
/// (task 077, DC-103). `None` when there is none.
fn streamed_command(command: &str, args: &[String]) -> Option<String> {
    match command {
        // The command xargs runs is its first operand (after its own
        // options, whose values may be attached or separate).
        "xargs" => {
            let mut i = 0;
            while i < args.len() {
                let tok = &args[i];
                let Some(body) = tok.strip_prefix('-') else {
                    return Some(basename(tok));
                };
                if body.is_empty() {
                    i += 1;
                    continue;
                }
                let head = body.trim_start_matches('-');
                let (flag, inline) = match head.split_once('=') {
                    Some((f, _)) => (f, true),
                    None => (head, false),
                };
                // A bare `-n`/`--max-args` consumes the next token; an
                // attached `-n1`/`--max-args=1` does not.
                let bare = body.len() == 1 || (body.starts_with('-') && !inline);
                if bare && XARGS_VALUE_FLAGS.contains(&flag) {
                    i += 2;
                    continue;
                }
                i += 1;
            }
            None
        }
        "find" => args
            .windows(2)
            .find(|w| w[0] == "-exec")
            .map(|w| basename(&w[1])),
        _ => None,
    }
}

/// `xargs rm` and `find … -delete` destroy targets that come from elsewhere
/// (stdin / a tree walk): the line is honestly unknowable (task 077,
/// DC-103).
fn streamed_targets_unknowable(command: &str, args: &[String]) -> bool {
    // `find … -delete` sweeps the walk; `-exec rm …` runs a writer.
    if command == "find" && args.iter().any(|a| a == "-delete") {
        return true;
    }
    streamed_command(command, args).is_some_and(|name| is_write_command(&name))
}

/// `xargs` options whose value is a separate token when written bare.
const XARGS_VALUE_FLAGS: &[&str] = &[
    "a",
    "arg-file",
    "d",
    "delimiter",
    "E",
    "eof",
    "I",
    "i",
    "L",
    "l",
    "n",
    "max-args",
    "P",
    "max-procs",
    "s",
    "max-chars",
];

/// The last path component of a command token (`/bin/rm` → `rm`).
fn basename(token: &str) -> String {
    Path::new(token)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned()
}

/// Command names whose targets a streamed invocation (`xargs …`,
/// `find -exec …`) destroys — conservative, so the line is flagged honestly
/// (task 077, DC-103).
fn is_write_command(name: &str) -> bool {
    matches!(
        name,
        "rm" | "shred"
            | "mv"
            | "cp"
            | "truncate"
            | "ln"
            | "tee"
            | "dd"
            | "sed"
            | "perl"
            | "ex"
            | "patch"
            | "install"
            | "chmod"
            | "chown"
            | "mkfs"
    )
}

/// Command names that remove their targets outright (`rm`, `shred`), so
/// `:undo` treats them as deletions rather than in-place edits — the delete
/// half of [`is_write_command`] (task 137, DC-103 residual).
fn is_delete_command(name: &str) -> bool {
    matches!(name, "rm" | "shred")
}

/// Whether one statement's `tokens` are a delete, seeing through the same
/// wrappers the snapshot planner does (task 137, DC-103).
fn tokens_delete(tokens: &[String], depth: usize) -> bool {
    // `then rm f`, `{ rm f`, `time rm f`: the keyword is not the command.
    let mut first = 0;
    while first < tokens.len() && SHELL_KEYWORDS.contains(&tokens[first].as_str()) {
        first += 1;
    }
    let tokens = &tokens[first..];
    if tokens.is_empty() {
        return false;
    }
    // A wrapper is transparent: the delete is in what it runs.
    if depth < MAX_ANALYZE_DEPTH {
        if let Some(wrapped) = unwrap_tokens(tokens) {
            return match wrapped {
                Wrapped::String(string) => line_deletes_depth(&string, depth + 1),
                Wrapped::Tokens(inner) => tokens_delete(inner, depth + 1),
                Wrapped::Unknowable | Wrapped::Nothing => false,
            };
        }
    }
    let command = basename(&tokens[0]);
    match command.as_str() {
        "rm" | "shred" => true,
        // `xargs rm` / `find … -delete`: the real command deletes, even
        // though its targets come from elsewhere.
        "xargs" | "find" => {
            streamed_command(&command, &tokens[1..]).is_some_and(|name| is_delete_command(&name))
                || (command == "find" && tokens[1..].iter().any(|a| a == "-delete"))
        }
        _ => false,
    }
}

/// Whether `line` deletes anything (task 137): **any** statement that
/// deletes makes the whole line a deletion, matching [`Plan`]'s
/// union-the-statements model.
fn line_deletes_depth(line: &str, depth: usize) -> bool {
    if depth > MAX_ANALYZE_DEPTH {
        return false;
    }
    let (statements, _) = split_statements(line);
    statements.iter().any(|statement| {
        let (tokens, _) = tokenize(statement);
        tokens_delete(&tokens, depth)
    })
}

/// Whether `line`, seen through command wrappers, is a deletion — the
/// restore class [`crate::journal::restore::classify`] needs, so a wrapped
/// `sudo rm f` is restored as a delete rather than an in-place edit (task
/// 137, DC-103). Pure and offline: it never reads a file or spawns
/// anything.
#[must_use]
pub fn is_delete(line: &str) -> bool {
    line_deletes_depth(line, 0)
}

/// `perl`'s short option cluster: does it edit in place? `-Mstrict`,
/// `-Ilib`, `-mfoo` and `-0…` attach a value, so the rest of the cluster is
/// not a set of short flags.
fn perl_in_place(body: &str) -> bool {
    let value_attached = matches!(
        body.chars().next(),
        Some('M' | 'I' | 'W' | 'X' | 'V' | 'T' | 'U' | 'm' | 'x' | '0')
    );
    !value_attached && body.contains('i')
}

/// A `sed`/`perl` program text (`s|a|b|`, `y/a/b/`) that reached the
/// positional list — it is not a file.
fn looks_like_a_program(token: &str) -> bool {
    let mut chars = token.chars();
    matches!(chars.next(), Some('s' | 'y'))
        && chars
            .next()
            .is_some_and(|delimiter| !delimiter.is_alphanumeric() && delimiter != '\\')
}

/// The absolute paths embedded in `line` (task 028's drift guard): the
/// quote-aware tokens (this module's tokenizer) that expand to absolute
/// paths. The command itself, options, and redirect markers are skipped;
/// **relative** paths are deliberately not returned — they would resolve
/// against a cwd that may no longer be the one the command ran in (the
/// record's cwd probe covers that case).
#[must_use]
pub fn embedded_absolute_paths(line: &str) -> Vec<PathBuf> {
    let (tokens, _) = tokenize(line);
    let mut out: Vec<PathBuf> = Vec::new();
    for (i, tok) in tokens.iter().enumerate() {
        if i == 0 {
            continue; // the command itself
        }
        if tok == ">" || tok == ">>" || tok == "<" || tok.starts_with('-') {
            continue;
        }
        if let Some(expanded) = expand(tok) {
            let path = PathBuf::from(&expanded);
            if path.is_absolute() && !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

/// Quote-aware tokenizer.
///
/// Returns (tokens, unsafe_line). Outside quotes, `| & ; ( )` and backticks
/// mark the whole line unsafe; `>` / `>>` become standalone marker tokens
/// (so `2>err.log` tokenizes to `2`, `>`, `err.log` and `echo >f.txt` to
/// `echo`, `>`, `f.txt`); `<` is a marker whose target is never tracked.
fn tokenize(line: &str) -> (Vec<String>, bool) {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut unsafe_line = false;
    let mut in_single = false;
    let mut in_double = false;

    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                current.push(c);
            }
            continue;
        }
        if in_double {
            match c {
                '"' => in_double = false,
                '\\' => {
                    if let Some(next) = chars.next() {
                        // Inside double quotes only `"` and `\` are special
                        // after a backslash; `$` keeps its meaning, which
                        // the expander will treat as a variable reference.
                        if next == '"' || next == '\\' {
                            current.push(next);
                        } else {
                            current.push('\\');
                            current.push(next);
                        }
                    }
                }
                _ => current.push(c),
            }
            continue;
        }
        match c {
            ' ' | '\t' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            '\'' => in_single = true,
            '"' => in_double = true,
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            '|' | '&' | ';' | '(' | ')' | '`' => {
                unsafe_line = true;
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            '>' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                let marker = if chars.peek() == Some(&'>') {
                    chars.next();
                    ">>"
                } else {
                    ">"
                };
                tokens.push(marker.to_owned());
            }
            '<' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push("<".to_owned());
            }
            _ => current.push(c),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    (tokens, unsafe_line)
}

/// The home directory a shell would expand `~` to: `$HOME` when set and
/// non-empty (unix), else the platform default (`USERPROFILE` on Windows,
/// via `dirs`).
fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
}

/// Expand `~` and `$VARS` in a token. `None` means "untrackable": globs,
/// unresolvable variables, `~user`, or shell specials.
fn expand(token: &str) -> Option<String> {
    // Globs make the target set unknowable without a shell.
    if token.contains(['*', '?', '[', ']']) {
        return None;
    }

    let mut out = String::new();
    let mut rest = token;
    while let Some(dollar) = rest.find('$') {
        out.push_str(&rest[..dollar]);
        let after = &rest[dollar + 1..];
        let (name, consumed) = if let Some(body) = after.strip_prefix('{') {
            let close = body.find('}')?;
            (body[..close].to_owned(), 1 + close + 1)
        } else {
            let name: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() {
                // `$?`, `$$`, `$!`, `$(`, bare `$` …: not trackable.
                return None;
            }
            let consumed = name.len();
            (name, consumed)
        };
        if name.is_empty() {
            return None;
        }
        let value = std::env::var(&name).ok()?;
        out.push_str(&value);
        rest = &after[consumed..];
    }
    out.push_str(rest);

    // A variable may have expanded into glob characters.
    if out.contains(['*', '?', '[', ']']) {
        return None;
    }

    // Home-directory expansion (only plain `~` and `~/…`).
    if out == "~" {
        return home_dir().map(|p| p.display().to_string());
    }
    if let Some(stripped) = out.strip_prefix("~/") {
        return Some(home_dir()?.join(stripped).display().to_string());
    }
    if out.starts_with("~") {
        // `~user/…`: not our home, untrackable.
        return None;
    }
    Some(out)
}

/// Resolve a (possibly relative) path against the working directory and
/// classify its privacy.
fn resolve(expanded: String, cwd: Option<&Path>) -> Tracked {
    let path = resolve_path(expanded, cwd);
    let redact = is_privacy_excluded(&path);
    Tracked { path, redact }
}

/// Join a (possibly relative) path onto the working directory (when both
/// are known) — the path form the restore half and the patch diff read use.
fn resolve_path(expanded: String, cwd: Option<&Path>) -> PathBuf {
    match cwd {
        Some(dir) if !Path::new(&expanded).is_absolute() => dir.join(&expanded),
        _ => PathBuf::from(expanded),
    }
}

/// Privacy exclusions (task card 013): the *name* of these files is
/// journaled, but zero bytes of their content are ever stored.
#[must_use]
pub fn is_privacy_excluded(path: &Path) -> bool {
    // Any `.ssh` directory component (id_rsa, known_hosts, …).
    if path.components().any(|c| c.as_os_str() == ".ssh") {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if name == ".env" || name.starts_with(".env.") {
        return true;
    }
    if lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
        || lower.ends_with(".kdbx")
        || lower.ends_with(".gpg")
        || name == ".netrc"
    {
        return true;
    }
    // SSH/OpenSSH key files.
    if lower.starts_with("id_rsa")
        || lower.starts_with("id_ed25519")
        || lower.starts_with("id_ecdsa")
        || lower.starts_with("id_dsa")
    {
        return true;
    }
    // Credential-ish names.
    lower.contains("credential")
        || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("secret")
        || lower.contains("token")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cwd() -> PathBuf {
        std::env::temp_dir().join("basher-parse-test-cwd")
    }

    fn paths(plan: &Plan) -> Vec<String> {
        plan.tracked
            .iter()
            .map(|t| t.path.display().to_string())
            .collect()
    }

    #[test]
    fn rm_simple_target() {
        let p = plan("rm file.txt", Some(cwd().as_path()));
        assert!(!p.untracked);
        assert_eq!(
            paths(&p),
            vec![cwd().join("file.txt").display().to_string()]
        );
    }

    #[test]
    fn rm_options_ignored() {
        let p = plan("rm -rf build", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("build").display().to_string()]);
    }

    #[test]
    fn mv_snapshots_both_ends() {
        let p = plan("mv a.txt b.txt", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![
                cwd().join("a.txt").display().to_string(),
                cwd().join("b.txt").display().to_string()
            ]
        );
    }

    #[test]
    fn cp_snapshots_both_ends() {
        let p = plan("cp -f x y", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![
                cwd().join("x").display().to_string(),
                cwd().join("y").display().to_string()
            ]
        );
    }

    #[test]
    fn truncate_skips_size_value() {
        let p = plan("truncate -s 0 log.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("log.txt").display().to_string()]);
    }

    #[test]
    fn ln_only_when_forced() {
        assert!(plan("ln a b", Some(cwd().as_path())).tracked.is_empty());
        let p = plan("ln -sf target link", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![
                cwd().join("target").display().to_string(),
                cwd().join("link").display().to_string()
            ]
        );
    }

    #[test]
    fn editors_track_targets() {
        for cmd in ["nano", "vim", "vi", "joe", "micro"] {
            let p = plan(&format!("{cmd} notes.md"), Some(cwd().as_path()));
            assert_eq!(
                paths(&p),
                vec![cwd().join("notes.md").display().to_string()]
            );
        }
        // Plain emacs writes backups: untracked; `emacs -nw` is tracked.
        assert!(plan("emacs notes.md", Some(cwd().as_path()))
            .tracked
            .is_empty());
        let p = plan("emacs -nw notes.md", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("notes.md").display().to_string()]
        );
    }

    #[test]
    fn redirect_targets_tracked_regardless_of_command() {
        let p = plan("echo hi > f.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("f.txt").display().to_string()]);

        let p = plan("echo hi >> f.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("f.txt").display().to_string()]);

        // Attached redirect: `echo >f.txt`.
        let p = plan("echo >f.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("f.txt").display().to_string()]);

        // File-descriptor redirect: `cmd 2>err.log`.
        let p = plan("make 2>err.log", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("err.log").display().to_string()]);

        // Input redirect is never a write target.
        assert!(plan("wc < in.txt", Some(cwd().as_path()))
            .tracked
            .is_empty());
    }

    /// Task 076, DC-065: the line is cut into statements and each statement's
    /// targets count — a pipeline segment that redirects a file really does
    /// write that file, and a substitution's inner command still targets one.
    #[test]
    fn compound_lines_track_every_statement() {
        // `tee` is a write class (task 077): both ends of the pipe count.
        let p = plan("rm a.txt | tee b.txt", Some(cwd().as_path()));
        assert!(!p.untracked);
        assert_eq!(
            paths(&p),
            vec![
                cwd().join("a.txt").display().to_string(),
                cwd().join("b.txt").display().to_string()
            ]
        );

        let p = plan("rm a.txt && rm b.txt", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![
                cwd().join("a.txt").display().to_string(),
                cwd().join("b.txt").display().to_string()
            ]
        );

        let p = plan("rm a.txt; rm b.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p).len(), 2);

        let p = plan("(rm a.txt)", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("a.txt").display().to_string()]);

        let p = plan("cat f.txt | grep x > out.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("out.txt").display().to_string()]);

        let p = plan("echo $(sed -i 's/a/b/' f.txt)", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("f.txt").display().to_string()]);

        // Nothing nameable: the substitution's result is unknowable, and
        // the line says so (task 077, DC-103) rather than being silently
        // empty.
        let p = plan("rm $(cat list.txt)", Some(cwd().as_path()));
        assert!(p.tracked.is_empty());
        assert!(p.untracked);
    }

    /// The owner's report (2026-11-13): an append to `~/.zshrc` through a
    /// heredoc was journalled but not undoable, because the `;` inside the
    /// heredoc *body* (script text, not commands) marked the whole line
    /// untracked (task 076, DC-065).
    #[test]
    fn a_heredoc_body_is_data_not_commands() {
        let line = "cat >> notes.txt << 'EOF'\n\n# Colored prompt\n\
                    if [ \"$USER\" = root ]; then\n  PS1='red'\nfi\nEOF\ntail -8 notes.txt";
        let p = plan(line, Some(cwd().as_path()));
        assert!(!p.untracked, "a terminated heredoc is parseable");
        assert_eq!(
            paths(&p),
            vec![cwd().join("notes.txt").display().to_string()]
        );

        // `<<-` strips leading tabs; a quoted delimiter is one word.
        let line = "cat >> notes.txt <<-\"TSV\"\n\ta\tb\n\tTSV";
        let p = plan(line, Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("notes.txt").display().to_string()]
        );

        // An unterminated heredoc: the shell would still be waiting for the
        // body, so nothing is claimed.
        let p = plan(
            "cat >> notes.txt << 'EOF'\nrm f.txt\n",
            Some(cwd().as_path()),
        );
        assert!(p.untracked);
    }

    /// The owner's second command: `sed -i '' 's|…|…|' ~/.zshrc` tracked
    /// nothing because `sed` was not a command class at all — and the `|`
    /// inside the program is data, not a pipeline (task 076, DC-065).
    #[test]
    fn in_place_editors_track_their_files_not_their_program() {
        let notes = cwd().join("notes.txt").display().to_string();
        for line in [
            // The owner's BSD form: the empty suffix disappears at tokenizing.
            r"sed -i '' 's|a|b|' notes.txt",
            // … and its program is a pipe-delimited expression.
            r"sed -i '' 's|%F{blue}%~%f %~%# |%F{blue}%~%f %# |' notes.txt",
            "sed -i 's/a/b/' notes.txt",
            "sed -i.bak 's/a/b/' notes.txt",
            "sed -i -e 's/a/b/' notes.txt",
            "sed --in-place=.bak 's/a/b/' notes.txt",
            // The BSD form with a *bare* suffix token: the suffix is skipped
            // with the program, so only the file is left.
            "sed -i .bak 's|a|b|' notes.txt",
        ] {
            let p = plan(line, Some(cwd().as_path()));
            assert_eq!(paths(&p), vec![notes.clone()], "line {line:?}");
        }

        // Without `-i` sed writes to stdout: nothing to undo.
        assert!(plan("sed 's/a/b/' notes.txt", Some(cwd().as_path()))
            .tracked
            .is_empty());
        // Several files are all targets.
        let p = plan("sed -i 's/a/b/' a.txt b.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p).len(), 2);

        // perl: `-pi` / `-i.bak` are in place, `-e` carries the program, and
        // `-Mstrict`'s attached module is not an in-place flag.
        for line in [
            "perl -pi -e 's/a/b/' notes.txt",
            "perl -i.bak -pe 's/a/b/' notes.txt",
            "perl -pi 's/a/b/' notes.txt",
        ] {
            let p = plan(line, Some(cwd().as_path()));
            assert_eq!(paths(&p), vec![notes.clone()], "line {line:?}");
        }
        assert!(plan("perl -e 'print 1' notes.txt", Some(cwd().as_path()))
            .tracked
            .is_empty());
        assert!(plan(
            "perl -Mstrict -e 'print 1' notes.txt",
            Some(cwd().as_path())
        )
        .tracked
        .is_empty());

        // `ex` is an editor; `patch` writes the files it is given on its
        // command line (the ones inside the diff are unknowable).
        assert_eq!(
            paths(&plan("ex notes.txt", Some(cwd().as_path()))),
            vec![notes.clone()]
        );
        assert_eq!(
            paths(&plan("patch notes.txt < d.diff", Some(cwd().as_path()))),
            vec![notes.clone()]
        );
        assert_eq!(
            paths(&plan("patch -i d.diff notes.txt", Some(cwd().as_path()))),
            vec![notes.clone()]
        );
        assert!(plan("patch -p1 < d.diff", Some(cwd().as_path()))
            .tracked
            .is_empty());
        assert!(plan("patch -d sub < d.diff", Some(cwd().as_path()))
            .tracked
            .is_empty());
    }

    /// A shell keyword opens a statement without being its command.
    #[test]
    fn leading_keywords_do_not_hide_the_command() {
        for line in [
            "if [ -f x ]; then rm f.txt; fi",
            "while true; do rm f.txt; done",
            "for f in a b; do rm f.txt; done",
            "{ rm f.txt; }",
            "! rm f.txt",
            "time rm f.txt",
        ] {
            let p = plan(line, Some(cwd().as_path()));
            assert!(
                paths(&p).contains(&cwd().join("f.txt").display().to_string()),
                "line {line:?} tracked {:?}",
                paths(&p)
            );
        }
    }

    /// `untracked` is now only for a line that cannot be cut into statements
    /// at all; a pipe (`rm a | tee b`) is not that any more.
    #[test]
    fn broken_lines_are_untracked() {
        let p = plan("rm f.txt; echo 'oops", Some(cwd().as_path()));
        assert!(p.untracked);
        let p = plan("rm f.txt && rm g.txt", Some(cwd().as_path()));
        assert!(!p.untracked);
        let p = plan("echo hi | grep h", Some(cwd().as_path()));
        assert!(!p.untracked);
    }

    #[test]
    fn quoted_pipeline_is_not_unsafe() {
        // `rm 'a | b'` is one literal filename, not a pipeline.
        let p = plan(r"rm 'a | b.txt'", Some(cwd().as_path()));
        assert!(!p.untracked);
        assert_eq!(
            paths(&p),
            vec![cwd().join("a | b.txt").display().to_string()]
        );
    }

    #[test]
    fn quoted_paths_keep_spaces() {
        let p = plan("rm 'other file.txt'", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("other file.txt").display().to_string()]
        );

        let p = plan(r#"rm "dual file.txt""#, Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("dual file.txt").display().to_string()]
        );

        // Escaped quotes outside quotes are literal quote characters in the
        // filename (bash semantics); whitespace still splits words.
        let p = plan(r#"rm \"plain.txt\""#, Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("\"plain.txt\"").display().to_string()]
        );
    }

    #[test]
    fn globs_are_untracked() {
        for line in ["rm *", "rm src/*.rs", "rm f?.txt", "rm [ab].txt"] {
            let p = plan(line, Some(cwd().as_path()));
            assert!(!p.untracked, "a glob token untracks itself, not the line");
            assert!(p.tracked.is_empty(), "line {line:?}");
        }
    }

    #[test]
    fn var_expansion_when_resolvable() {
        std::env::set_var("BASHER_TEST_FILE", "vars_target.txt");
        let p = plan("rm $BASHER_TEST_FILE", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("vars_target.txt").display().to_string()]
        );

        let p = plan("rm ${BASHER_TEST_FILE}", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("vars_target.txt").display().to_string()]
        );

        // Unset variable → untracked (not unsafe, not tracked).
        let p = plan("rm $BASHER_UNSET_VAR_XYZ", Some(cwd().as_path()));
        assert!(p.tracked.is_empty());
        assert!(!p.untracked);

        // Shell specials → untracked.
        let p = plan("rm $?", Some(cwd().as_path()));
        assert!(p.tracked.is_empty());
        std::env::remove_var("BASHER_TEST_FILE");
    }

    #[test]
    fn tilde_expansion() {
        let p = plan("rm ~/scratch.txt", Some(cwd().as_path()));
        let home = home_dir().expect("the test machine has a home directory");
        assert_eq!(
            paths(&p),
            vec![home.join("scratch.txt").display().to_string()]
        );
        // `~user` is not our home.
        assert!(plan("rm ~alice/x", Some(cwd().as_path()))
            .tracked
            .is_empty());
    }

    #[test]
    fn unknown_command_tracks_nothing_but_redirects_still_count() {
        assert!(plan("ls -la", Some(cwd().as_path())).tracked.is_empty());
        let p = plan("git status > out.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("out.txt").display().to_string()]);
    }

    #[test]
    fn dedupe_repeated_paths() {
        let p = plan("mv a.txt a.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p).len(), 1);
    }

    #[test]
    fn no_cwd_keeps_relative_paths_as_given() {
        let p = plan("rm file.txt", None);
        assert_eq!(paths(&p), vec!["file.txt".to_owned()]);
    }

    // --- embedded absolute paths (task 028) --------------------------------

    /// The forward-slash form of a path: absolute on every platform, and
    /// the tokenizer takes backslashes as escape characters, so command
    /// lines always carry this form.
    fn shell_form(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

    #[test]
    fn embedded_absolute_paths_extracts_absolute_tokens_only() {
        // Paths built from `temp_dir()` are absolute on every platform.
        let tmp = std::env::temp_dir();
        let a = tmp.join("a");
        let log_b = tmp.join("log").join("b.txt");
        let p = embedded_absolute_paths(&format!("ls {} {}", shell_form(&a), shell_form(&log_b)));
        assert_eq!(p, vec![a.clone(), log_b]);
        // Relative paths are not returned: they would resolve against a
        // possibly-different cwd (the record's cwd probe covers that).
        assert!(embedded_absolute_paths("rm file.txt").is_empty());
        // The command itself, options, and redirect markers are skipped.
        let b = tmp.join("b");
        assert_eq!(
            embedded_absolute_paths(&format!("cp -rf {} {}", shell_form(&a), shell_form(&b))),
            vec![a, b]
        );
        let out = tmp.join("out.txt");
        assert_eq!(
            embedded_absolute_paths(&format!("echo hi > {}", shell_form(&out))),
            vec![out]
        );
        assert!(embedded_absolute_paths("pwd").is_empty());
    }

    #[test]
    fn embedded_absolute_paths_keeps_quoted_paths_and_skips_globs() {
        let tmp = std::env::temp_dir();
        let quoted = tmp.join("my file.txt");
        assert_eq!(
            embedded_absolute_paths(&format!("cat '{}'", shell_form(&quoted))),
            vec![quoted.clone()]
        );
        // A glob makes the token unexpandable: not returned.
        assert!(embedded_absolute_paths(&format!("ls {}", shell_form(&tmp.join("*")))).is_empty());
        // `$VARS` expand (the process environment); a `~` path expands to
        // the platform home directory and is absolute.
        let home = home_dir().expect("the test machine has a home directory");
        assert_eq!(
            embedded_absolute_paths("cat ~/x.txt"),
            vec![home.join("x.txt")]
        );
        // Dedupe, first-seen order.
        let dup = tmp.join("dup.txt");
        assert_eq!(
            embedded_absolute_paths(&format!("mv {} {}", shell_form(&dup), shell_form(&dup))),
            vec![dup]
        );
    }

    #[test]
    fn privacy_classification() {
        let base = Path::new("/home/u");
        assert!(is_privacy_excluded(&base.join(".env")));
        assert!(is_privacy_excluded(&base.join(".env.production")));
        assert!(is_privacy_excluded(&base.join("keys/server.pem")));
        assert!(is_privacy_excluded(&base.join(".ssh/id_rsa")));
        assert!(is_privacy_excluded(&base.join(".ssh/known_hosts")));
        assert!(is_privacy_excluded(&base.join("my-credentials.json")));
        assert!(is_privacy_excluded(&base.join("db_password.txt")));
        assert!(!is_privacy_excluded(&base.join("notes.txt")));
        assert!(!is_privacy_excluded(&base.join("README.md")));
    }

    #[test]
    fn redacted_flag_set_on_plan() {
        let p = plan("rm .env", Some(cwd().as_path()));
        assert_eq!(p.tracked.len(), 1);
        assert!(p.tracked[0].redact);
    }

    #[test]
    fn empty_and_blank_lines() {
        assert!(plan("", None).tracked.is_empty());
        assert!(plan("   ", None).tracked.is_empty());
    }

    #[test]
    fn escape_characters_outside_quotes() {
        let p = plan(r"rm my\ file.txt", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("my file.txt").display().to_string()]
        );
    }

    // --- task 077, DC-103: wrappers, `-c` strings, the new classes --------

    /// Every wrapper in the policy table is transparent: the classifier
    /// steps over the wrapper's own options and leading positionals and
    /// recurses into the command it wraps.
    #[test]
    fn wrappers_are_transparent() {
        let f = cwd().join("f.txt").display().to_string();
        for line in [
            "sudo rm f.txt",
            "sudo -u alice rm f.txt",
            "sudo --user=alice rm f.txt",
            "env FOO=1 rm f.txt",
            "env -u FOO rm f.txt",
            "nice -n 10 rm f.txt",
            "nice --adjustment=10 rm f.txt",
            "ionice -c 2 -n 7 rm f.txt",
            "nohup rm f.txt",
            "timeout 5 rm f.txt",
            "timeout --signal=KILL 5 rm f.txt",
            "stdbuf -o0 rm f.txt",
            "command rm f.txt",
            "command -p rm f.txt",
            "builtin rm f.txt",
            "exec rm f.txt",
            "exec -a name rm f.txt",
            "doas rm f.txt",
            "doas -u alice rm f.txt",
            "su -c 'rm f.txt'",
            "runuser -c 'rm f.txt'",
            "runuser -u alice -- rm f.txt",
            "systemd-run --user rm f.txt",
            "docker exec -it container rm f.txt",
            "docker exec -u root container rm f.txt",
        ] {
            let p = plan(line, Some(cwd().as_path()));
            assert_eq!(paths(&p), vec![f.clone()], "line {line:?}");
            assert!(!p.untracked, "line {line:?}");
        }

        // `flatpak run`'s first positional is the APP id, not the command.
        let p = plan("flatpak run com.example.App", Some(cwd().as_path()));
        assert!(p.tracked.is_empty());
        assert!(!p.untracked);
    }

    /// A wrapper never *reduces* the plain command's tracking: the force
    /// flag and the privacy exclusion survive unwrapping.
    #[test]
    fn wrappers_keep_the_force_flag_and_privacy() {
        // `ln` only writes when forced — through the wrapper too.
        assert!(plan("sudo ln a b", Some(cwd().as_path()))
            .tracked
            .is_empty());
        let p = plan("sudo ln -sf target link", Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![
                cwd().join("target").display().to_string(),
                cwd().join("link").display().to_string()
            ]
        );

        // Privacy exclusions apply after unwrapping.
        let p = plan("sudo nano ~/.env", Some(cwd().as_path()));
        assert_eq!(p.tracked.len(), 1);
        assert!(p.tracked[0].redact);
        assert!(plan("sudo rm -f .env", Some(cwd().as_path())).tracked[0].redact);
    }

    /// `command -v`/`-V` ask *where* a command is; they do not run it, so
    /// nothing is recursed into (task 077).
    #[test]
    fn command_v_is_a_query_not_a_run() {
        for line in ["command -v rm", "command -V rm", "command -p -v rm"] {
            let p = plan(line, Some(cwd().as_path()));
            assert!(p.tracked.is_empty(), "line {line:?}");
            assert!(!p.untracked, "line {line:?}");
        }
        // A `-v` that belongs to the wrapped command is not a query.
        let p = plan("command rm -v f.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("f.txt").display().to_string()]);
    }

    /// A `-c`/`eval` string is re-planned exactly as the shell would run it.
    #[test]
    fn shell_strings_are_replanned() {
        for (line, file) in [
            ("sh -c 'rm f.txt'", "f.txt"),
            ("bash -c 'rm f.txt'", "f.txt"),
            ("zsh -c 'rm f.txt'", "f.txt"),
            ("eval 'rm f.txt'", "f.txt"),
            ("eval rm f.txt", "f.txt"),
            ("su -c 'rm f.txt'", "f.txt"),
            ("bash -c 'rm a.txt; rm b.txt'", "a.txt"),
        ] {
            let p = plan(line, Some(cwd().as_path()));
            assert!(
                paths(&p).contains(&cwd().join(file).display().to_string()),
                "line {line:?} tracked {:?}",
                paths(&p)
            );
        }
        // Several statements inside the string are all tracked.
        let p = plan("sh -c 'rm a.txt; rm b.txt'", Some(cwd().as_path()));
        assert_eq!(paths(&p).len(), 2);
        // Nested strings recurse.
        let p = plan(r#"sh -c 'sh -c "rm two.txt"'"#, Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("two.txt").display().to_string()]);

        // A shell with no `-c` runs the script operand: not read → unknowable.
        let p = plan("bash script.sh", Some(cwd().as_path()));
        assert!(p.tracked.is_empty());
        assert!(p.untracked);
        // `bash` alone is an interactive shell, not an unknowable run.
        let p = plan("bash", Some(cwd().as_path()));
        assert!(!p.untracked);
    }

    /// `$VARS` inside a `-c` string expand with the same rules.
    #[test]
    fn shell_string_expands_variables() {
        std::env::set_var("BASHER_WRAP_FILE", "wrapped_target.txt");
        let p = plan(r#"bash -c "rm $BASHER_WRAP_FILE""#, Some(cwd().as_path()));
        assert_eq!(
            paths(&p),
            vec![cwd().join("wrapped_target.txt").display().to_string()]
        );
        std::env::remove_var("BASHER_WRAP_FILE");
    }

    /// The recursion is depth-bounded, so a self-referential chain
    /// terminates (the test completing is the proof) and the target beyond
    /// the bound is simply not claimed.
    #[test]
    fn shell_string_recursion_is_depth_bounded() {
        let mut line = String::from("rm deep.txt");
        for _ in 0..50 {
            line = format!("eval {line}");
        }
        let p = plan(&line, Some(cwd().as_path()));
        assert!(
            p.tracked.is_empty(),
            "past the depth bound nothing is claimed"
        );
    }

    /// `tee` writes (truncating unless `-a`) every positional file.
    #[test]
    fn tee_tracks_its_positional_files() {
        assert_eq!(
            paths(&plan("tee out.txt", Some(cwd().as_path()))),
            vec![cwd().join("out.txt").display().to_string()]
        );
        assert_eq!(
            paths(&plan("tee -a log.txt", Some(cwd().as_path()))),
            vec![cwd().join("log.txt").display().to_string()]
        );
        let p = plan("tee a.txt b.txt", Some(cwd().as_path()));
        assert_eq!(paths(&p).len(), 2);
        // No positional → stdout: nothing to track.
        assert!(plan("tee", Some(cwd().as_path())).tracked.is_empty());
    }

    /// `dd`: `of=` is the write target; `if=` and other operands are not.
    #[test]
    fn dd_tracks_only_the_of_target() {
        assert_eq!(
            paths(&plan(
                "dd if=/dev/zero of=f.img bs=1M",
                Some(cwd().as_path())
            )),
            vec![cwd().join("f.img").display().to_string()]
        );
        assert_eq!(
            paths(&plan("dd if=in.bin of=out.bin", Some(cwd().as_path()))),
            vec![cwd().join("out.bin").display().to_string()]
        );
        assert_eq!(
            paths(&plan("dd of=f.img", Some(cwd().as_path()))),
            vec![cwd().join("f.img").display().to_string()]
        );
        // An input alone writes nothing.
        assert!(plan("dd if=input.img", Some(cwd().as_path()))
            .tracked
            .is_empty());
    }

    /// `patch` reads the diff it is given (the one sanctioned filesystem
    /// read) and tracks the `+++ ` targets, honouring `-pN` and skipping
    /// `/dev/null`.
    #[test]
    fn patch_reads_the_named_diff_for_its_targets() {
        let dir = std::env::temp_dir().join(format!("basher-parse-patch-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let diff = dir.join("d.diff");
        std::fs::write(
            &diff,
            "--- a/src/f.rs\n+++ b/src/f.rs\n@@ -1 +1 @@\n-old\n+new\n\
             --- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n",
        )
        .unwrap();
        let d = diff.display().to_string();

        // `-i` names the diff; `-p1` strips the git `a/`/`b/` prefix.
        let p = plan(&format!("patch -p1 -i {d}"), None);
        assert_eq!(paths(&p), vec!["src/f.rs".to_owned()]);
        assert!(!p.untracked);

        // With no `-pN` a leading `b/` is dropped anyway.
        let p = plan(&format!("patch --input={d}"), None);
        assert_eq!(paths(&p), vec!["src/f.rs".to_owned()]);

        // The diff named as the second positional (after the target file).
        let p = plan(&format!("patch target.rs {d}"), None);
        assert!(paths(&p).contains(&"target.rs".to_owned()));
        assert!(paths(&p).contains(&"src/f.rs".to_owned()));

        // A diff on stdin has no file to read: unknowable.
        let p = plan("patch -p1 < d.diff", None);
        assert!(p.tracked.is_empty());
        assert!(p.untracked);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `xargs rm` and `find -delete` destroy targets that come from
    /// elsewhere: the line is honestly flagged unknowable, while a mixed
    /// line still snapshots the targets it *can* determine.
    #[test]
    fn streamed_targets_are_unknowable() {
        for line in [
            "xargs rm",
            "xargs -0 rm",
            "xargs -n1 rm",
            "xargs -I{} rm {}",
            "find . -name '*.tmp' -delete",
            "find . -name x -exec rm {} +",
        ] {
            let p = plan(line, Some(cwd().as_path()));
            assert!(p.untracked, "line {line:?}");
        }
        // A read-only stream is not unknowable.
        for line in ["xargs echo", "xargs -n1 grep foo", "find . -name x"] {
            let p = plan(line, Some(cwd().as_path()));
            assert!(!p.untracked, "line {line:?}");
        }

        // A mixed line keeps what it can see.
        let p = plan("rm a.txt; xargs rm", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("a.txt").display().to_string()]);
        assert!(p.untracked);
        let p = plan("rm a.txt; find . -delete", Some(cwd().as_path()));
        assert_eq!(paths(&p), vec![cwd().join("a.txt").display().to_string()]);
        assert!(p.untracked);
    }

    /// The honesty rules hold through a wrapper.
    #[test]
    fn honesty_rules_survive_a_wrapper() {
        // A glob through a wrapper is still a glob (token untracked, line fine).
        let p = plan("sudo rm *", Some(cwd().as_path()));
        assert!(p.tracked.is_empty());
        assert!(!p.untracked);
        // A command substitution through a wrapper is unknowable.
        let p = plan("sudo rm $(cat list.txt)", Some(cwd().as_path()));
        assert!(p.tracked.is_empty());
        assert!(p.untracked);
    }

    /// The restore classifier (task 137, DC-103) sees through the same
    /// wrappers the planner does.
    #[test]
    fn is_delete_sees_through_wrappers() {
        for line in [
            "rm f.txt",
            "shred f.txt",
            "/bin/rm f.txt",
            "sudo rm -f f.txt",
            "sudo -u alice shred f.txt",
            "env FOO=1 rm f.txt",
            "nohup rm f.txt",
            "timeout 5 rm f.txt",
            "stdbuf -oL rm f.txt",
            "command rm f.txt",
            "exec rm f.txt",
            "doas rm f.txt",
            "runuser -u root -- rm f.txt",
            "su -c 'rm f.txt'",
            "systemd-run rm f.txt",
            "docker exec ctr rm f.txt",
            "flatpak run org.x rm f.txt",
            "sh -c 'rm f.txt'",
            "bash -c \"rm f.txt\"",
            "eval 'rm f.txt'",
            "xargs rm",
            "find . -delete",
            "find . -exec rm {} +",
            "then rm f.txt",
            "rm a.txt; touch b.txt",
        ] {
            assert!(is_delete(line), "{line} should be a delete");
        }
        for line in [
            "mv a b",
            "cp a b",
            "nano f.txt",
            "echo x > f.txt",
            "command -v rm",
            "sh script.sh",
            "sudo -v",
            "xargs cp",
            "find . -name x",
            "find . -exec cp {} dst +",
            "",
        ] {
            assert!(!is_delete(line), "{line} should not be a delete");
        }
    }
}
