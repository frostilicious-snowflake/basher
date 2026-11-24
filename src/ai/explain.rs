//! The `Ctrl+X` / `:explain` prompt (task 017, BR-023).
//!
//! The "last command output" attached to the turn is read from the **grid**
//! ([`crate::ai::screen::snapshot`]), not from a byte stream: the grid holds
//! what the screen actually shows, so it carries the shell's final line and its
//! output with no line-editing artifacts. An earlier byte-stream capture kept
//! zsh's raw echo — `<first char>` + a backspace + the whole line — and the
//! in-place delete (`ESC[P`) it stripped, so a deleted word could reach the
//! model (BR-023: `sudo lsof` read as `ssudo lsof`).
//!
//! This module is pure (no I/O) and fully unit-testable.

/// Format the explain turn's input (task 017): the request, the current
/// directory, the last exit code *when the seam knows one* (127 today —
/// exit-code detection is otherwise deferred to shell integration), the
/// dialect the assistant's own commands run in when it differs from the
/// user's shell (card 114), and the captured block between `---` fences.
#[must_use]
pub fn format_explain_input(
    lines: &[String],
    cwd: Option<&std::path::Path>,
    exit_code: Option<i32>,
) -> String {
    let mut out = String::from("Explain the last command output:");
    if let Some(cwd) = cwd {
        out.push_str("\ncurrent directory: ");
        out.push_str(&cwd.display().to_string());
    }
    if let Some(code) = exit_code {
        out.push_str(&format!("\nlast exit code: {code}"));
    }
    // The sidecar's shell, not the user's: on Windows they differ (cmd.exe vs
    // PowerShell), and the model must write for the one its commands reach.
    if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
        out.push('\n');
        out.push_str(dialect);
    }
    out.push_str("\n\n---\n");
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("---");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_input_carries_request_cwd_and_exit_code() {
        let lines = vec!["1".to_owned(), "2".to_owned(), "3".to_owned()];
        let input = format_explain_input(&lines, Some(std::path::Path::new("/tmp/x")), Some(127));
        let mut expected = String::from(
            "Explain the last command output:\n\
             current directory: /tmp/x\n\
             last exit code: 127",
        );
        if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
            expected.push('\n');
            expected.push_str(dialect);
        }
        expected.push_str("\n\n---\n1\n2\n3\n---");
        assert_eq!(input, expected);
    }

    /// Card 114 requirement 6: the request context names the shell the
    /// assistant's commands reach, but only where it differs from the user's
    /// own — so the line is present on Windows and absent elsewhere, and it
    /// never carries a path.
    #[test]
    fn the_dialect_line_is_present_only_where_the_sidecar_shell_differs() {
        let input = format_explain_input(&["out".to_owned()], None, None);
        if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
            assert!(dialect.contains("os: windows"), "dialect: {dialect}");
            assert!(dialect.contains("shell: cmd.exe"), "dialect: {dialect}");
            assert!(input.contains(dialect), "input: {input}");
        } else {
            assert!(!input.contains("shell:"), "input: {input}");
            assert!(!input.contains("os:"), "input: {input}");
        }
        // One line, and no path leaked into it.
        let dialect = crate::sidecar::ai_shell_dialect().unwrap_or("");
        assert!(!dialect.contains('\n'), "dialect: {dialect}");
        assert!(!dialect.contains('\\'), "dialect: {dialect}");
        assert!(!dialect.contains('/'), "dialect: {dialect}");
    }

    #[test]
    fn the_input_omits_the_unknown_exit_code_honestly() {
        let lines = vec!["out".to_owned()];
        let input = format_explain_input(&lines, None, None);
        let mut expected = String::from("Explain the last command output:");
        if let Some(dialect) = crate::sidecar::ai_shell_dialect() {
            expected.push('\n');
            expected.push_str(dialect);
        }
        expected.push_str("\n\n---\nout\n---");
        assert_eq!(input, expected);
        assert!(!input.contains("exit code"));
        assert!(!input.contains("current directory"));
    }
}
