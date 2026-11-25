//! The clipboard seam (task 088, DC-075; the macOS pasteboard leg is DC-109,
//! BR-025).
//!
//! One entry point, [`copy`], serves every copy path in the app — a grid drag's
//! release, a panel-transcript drag's release, `:copy`, `Ctrl+Shift+C` and
//! `:export clip`. It writes **two** mechanisms where they exist, because no
//! single one reaches every host:
//!
//! 1. **OSC 52** (`ESC ] 52 ; c ; <base64> BEL`) to the app's own stdout — the
//!    portable path. It needs no external binary and works over SSH, where the
//!    clipboard that matters belongs to the *local* terminal. This is DC-075's
//!    mechanism and it stays first.
//! 2. **The platform pasteboard** — the OS seam below (`pbcopy` on macOS). The
//!    escape in (1) is fire-and-forget: a terminal that implements no OSC 52
//!    parses it as nothing and reports nothing, so the copy silently lands
//!    nowhere. That is exactly the macOS default — Apple's Terminal.app has no
//!    OSC 52 — and the owner's report (BR-025): pasting elsewhere yielded the
//!    old clipboard, with no error from Basher. `pbcopy` is what actually
//!    reaches the pasteboard there. The write is best-effort: it fails
//!    harmlessly over SSH to a host without a pasteboard, and OSC 52 in (1)
//!    still carries the text for that case.
//!
//! A copy counts as done when **either** mechanism succeeded. The OSC 52 size
//! cap still bounds the escape (a terminal that silently drops an oversized
//! payload would be indistinguishable from one that ignores OSC 52), so a
//! payload too large for the escape can still land on the macOS pasteboard.
//!
//! The seam is the whole of the OS-specific surface: [`pasteboard_program`] is
//! the only platform fact in the tree's clipboard path, and the escape and the
//! base64 live in [`crate::export`] where they are pure and unit-tested.

use std::io::Write as _;
use std::process::{Command, Stdio};

/// The platform's pasteboard program, when the platform has one.
///
/// macOS ships `pbcopy` in the base system — no install, no PATH surprise — so
/// it is the one OS fact in this file. Linux and Windows rely on OSC 52 alone:
/// neither has a single always-present clipboard binary (`xclip`, `xsel` and
/// `wl-copy` are optional and display-server-specific; `clip.exe` on Windows
/// re-routes text through a console).
#[must_use]
pub fn pasteboard_program() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        Some("pbcopy")
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Copy `text` to the host clipboard through every mechanism this platform has
/// (see the module docs). `Err` carries the one reason nothing worked, already
/// localized: an oversized OSC 52 payload, a failed stdout write, or a failed
/// pasteboard write.
pub fn copy(text: &str) -> Result<(), String> {
    let osc = osc_write(text);
    let pasted = write_pasteboard(text);
    if osc.is_ok() || matches!(pasted, Some(Ok(()))) {
        return Ok(());
    }
    // Nothing landed. Prefer the pasteboard's own reason when the platform has
    // one — a spawn or exit failure is concrete — else the OSC 52 reason (an
    // oversized payload, or a failed stdout write).
    if let Some(Err(err)) = pasted {
        return Err(err);
    }
    osc
}

/// Write the OSC 52 escape for `text` to the app's own stdout (the terminal
/// that owns the clipboard), or the localized "too large" reason when the
/// payload does not fit [`crate::export::CLIPBOARD_MAX_BYTES`].
fn osc_write(text: &str) -> Result<(), String> {
    match crate::export::osc52_clipboard(text) {
        Some(payload) => write_stdout(payload.as_bytes()),
        None => Err(crate::i18n::ta(
            "app-too-large-for-the-clipboard-kb-use",
            &[("arg1", format!("{}", text.len() / 1024))],
        )),
    }
}

/// Write the raw escape bytes to the app's stdout and flush. `Err` is the
/// localized "clipboard write failed" reason.
fn write_stdout(bytes: &[u8]) -> Result<(), String> {
    let mut stdout = std::io::stdout();
    stdout
        .write_all(bytes)
        .and_then(|()| stdout.flush())
        .map_err(|err| {
            crate::i18n::ta(
                "app-clipboard-write-failed-err",
                &[("err", format!("{err}"))],
            )
        })
}

/// Write `text` to the platform pasteboard, or `None` where the platform has no
/// pasteboard program ([`pasteboard_program`] is `None`). `Err` is localized.
fn write_pasteboard(text: &str) -> Option<Result<(), String>> {
    let program = pasteboard_program()?;
    Some(
        write_through(program, &[], text).map_err(|reason| {
            crate::i18n::ta("app-clipboard-write-failed-err", &[("err", reason)])
        }),
    )
}

/// Run `program` with `args`, feeding `text` on its stdin, and report success
/// only when it exits 0.
///
/// Both stdio ends are nulled so a helper can never paint over the TUI, and the
/// child is always waited for — including when the stdin write fails — so no
/// helper is left behind (BR-027). The `Err` reason is technical and
/// English-only; the caller wraps it in a localized message.
fn write_through(program: &str, args: &[&str], text: &str) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("{program}: {err}"))?;
    // Feed the text; dropping the handle at the end of the match arm closes the
    // pipe — the EOF the helper waits for before it writes the pasteboard.
    let written = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(text.as_bytes()),
        None => Ok(()),
    };
    let status = child.wait();
    match (written, status) {
        (Err(err), _) => Err(format!("{program}: {err}")),
        (Ok(()), Err(err)) => Err(format!("{program}: {err}")),
        (Ok(()), Ok(status)) if status.success() => Ok(()),
        (Ok(()), Ok(status)) => Err(format!("{program} exited with {status}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasteboard_program_matches_the_platform() {
        // macOS owns `pbcopy`; the other platforms have no single always-present
        // clipboard binary and rely on OSC 52 alone.
        #[cfg(target_os = "macos")]
        assert_eq!(pasteboard_program(), Some("pbcopy"));
        #[cfg(not(target_os = "macos"))]
        assert_eq!(pasteboard_program(), None);
    }

    #[cfg(unix)]
    #[test]
    fn write_through_feeds_the_childs_stdin() {
        // `sh -c 'cat > "$1"' sh <file>` copies its stdin into a file, so the
        // assertion is on the exact bytes that crossed the pipe — the same
        // contract `pbcopy` is driven with.
        let dir = std::env::temp_dir().join(format!("basher-clipboard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.txt");
        let text = "the exact bytes\nthe child must receive";
        write_through(
            "sh",
            &["-c", "cat > \"$1\"", "sh", path.to_str().unwrap()],
            text,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn write_through_reports_a_missing_program() {
        assert!(write_through("basher-no-such-clipboard-helper", &[], "x").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn write_through_reports_a_non_zero_exit() {
        // A helper that exits non-zero must be a failure, never a silent Ok.
        assert!(write_through("false", &[], "x").is_err());
    }
}
