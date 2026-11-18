//! Shell integration (task 062): the OSC 7 working-directory protocol.
//!
//! Windows has no `/proc` and no supported way to query a child's working
//! directory; PowerShell does not reliably keep its process cwd in sync with
//! its location either. So the shell *reports* its directory on the terminal
//! stream, VS Code shell-integration style: an injected prompt wrapper writes
//! `ESC ] 7 ; file://<host>/<path> BEL`, and [`Osc7Scanner`] reads it back out
//! of the PTY byte stream.
//!
//! Everything in this module is pure and platform-agnostic: the scanner (a
//! resumable, chunk-boundary-safe state machine that inspects a chunk without
//! consuming it — every byte is still forwarded to the terminal parser) and
//! the percent-decoder are unit-testable without a PTY, and the wrapper script
//! is a constant. That keeps the OS-specific half of the seam — writing the
//! script next to the state dir, naming the program — in `src/terminal/pty.rs`
//! (DC-025).

use std::path::PathBuf;

/// The PowerShell prompt wrapper written to the state dir at spawn and pointed
/// at by the `BASHER_SHELL_INTEGRATION` environment variable.
///
/// It captures the current `prompt` function (the user's profile has already
/// loaded — profiles run before `-Command`), replaces it with one that emits
/// OSC 7 and then delegates, so the user's prompt is preserved. PS 5.1 has no
/// `` `e ``, so the escape bytes are built from `[char]27` / `[char]7`;
/// `([System.Uri]$dir).AbsoluteUri` supplies the percent-encoded, forward-slash
/// URI (`C:\a b` → `file:///C:/a%20b`).
///
/// Only Windows installs it (unix answers `cwd()` from the kernel), so the
/// constant exists off unix only; the scanner below is used everywhere.
#[cfg(not(unix))]
pub const PS_INTEGRATION_SCRIPT: &str = r#"# Basher shell integration (task 062).
# Sourced once, via `-Command & $env:BASHER_SHELL_INTEGRATION`. Wraps `prompt`
# so every prompt reports the working directory over OSC 7.
$global:__basher_prompt = $function:prompt
function global:prompt {
    try {
        $__basher_dir = (Get-Location).Path
        if ($__basher_dir) {
            $__basher_uri = ([System.Uri]$__basher_dir).AbsoluteUri
            [Console]::Write("$([char]27)]7;$__basher_uri$([char]7)")
        }
    } catch { }
    if ($global:__basher_prompt) { & $global:__basher_prompt }
}
"#;

/// Maximum OSC payload retained before the sequence is abandoned. A runaway or
/// hostile stream must not grow the buffer without bound.
const OSC_CAP: usize = 4096;

/// Where the scanner's state machine is in the byte stream.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Ordinary output.
    #[default]
    Ground,
    /// Saw `ESC` in ground: the next byte decides (`]` opens an OSC).
    Esc,
    /// Inside an OSC sequence, collecting the payload.
    Osc,
    /// Inside an OSC and just saw an `ESC` (a possible `ESC \` terminator).
    OscEsc,
}

/// A resumable OSC 7 scanner.
///
/// Feed it every raw PTY chunk, in order; it returns the working directory
/// whenever a complete, well-formed OSC 7 report appears. The scanner never
/// copies the chunk and never removes bytes from it — the caller forwards the
/// untouched bytes to the terminal parser, so an OSC 7 that alacritty ignores
/// is still exactly what the shell sent.
#[derive(Debug, Default)]
pub struct Osc7Scanner {
    state: State,
    /// The OSC payload after `ESC ]` (parameters and text), accumulated across
    /// chunk boundaries.
    payload: Vec<u8>,
}

impl Osc7Scanner {
    /// Create a scanner in the ground state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inspect `chunk` and return the working directory if it completes an
    /// OSC 7 report (`ESC ] 7 ; file://…`). `chunk` is not modified.
    pub fn feed(&mut self, chunk: &[u8]) -> Option<PathBuf> {
        let mut found = None;
        for &b in chunk {
            match self.state {
                State::Ground => {
                    if b == 0x1b {
                        self.state = State::Esc;
                    }
                }
                State::Esc => {
                    if b == b']' {
                        self.state = State::Osc;
                        self.payload.clear();
                    } else if b != 0x1b {
                        // Not an OSC: drop the ESC and resume in ground.
                        self.state = State::Ground;
                    }
                    // A repeated ESC keeps us in `Esc`.
                }
                State::Osc => {
                    if b == 0x07 {
                        // BEL terminator.
                        found = parse_osc7(&self.payload).or(found);
                        self.state = State::Ground;
                        self.payload.clear();
                    } else if b == 0x1b {
                        self.state = State::OscEsc;
                    } else if self.payload.len() >= OSC_CAP {
                        // Cap exceeded: abandon the sequence, resume in ground.
                        self.state = State::Ground;
                        self.payload.clear();
                    } else {
                        self.payload.push(b);
                    }
                }
                State::OscEsc => {
                    if b == b'\\' {
                        // `ESC \` (ST) terminator.
                        found = parse_osc7(&self.payload).or(found);
                        self.state = State::Ground;
                        self.payload.clear();
                    } else {
                        // Not an ST: the ESC did not terminate the OSC. Treat
                        // this byte as ground input so a following `ESC ]` is
                        // still seen.
                        self.state = if b == 0x1b { State::Esc } else { State::Ground };
                    }
                }
            }
        }
        found
    }
}

/// Parse an OSC payload (`7;file://…`) into a path. Returns `None` for any
/// other OSC code or a malformed URI.
fn parse_osc7(payload: &[u8]) -> Option<PathBuf> {
    // The code is everything before the first `;` (OSC parameters).
    let semicolon = payload.iter().position(|&b| b == b';')?;
    if payload[..semicolon] != *b"7" {
        return None;
    }
    parse_file_uri(&payload[semicolon + 1..])
}

/// Parse a `file://<host>/<path>` URI (percent-encoded) into a path.
fn parse_file_uri(uri: &[u8]) -> Option<PathBuf> {
    let rest = uri.strip_prefix(b"file://")?;
    // The authority (host) runs up to the first `/`; an empty host is accepted
    // (the three-slash form `file:///C:/x`).
    let (authority, path) = match rest.iter().position(|&b| b == b'/') {
        Some(slash) => (&rest[..slash], &rest[slash..]),
        None => (rest, &b""[..]),
    };
    if path.is_empty() {
        return None;
    }
    Some(uri_to_path(
        &percent_decode(authority),
        &percent_decode(path),
    ))
}

/// Turn a decoded URI authority + path into a path.
///
/// The URI path is forward-slashed; Windows needs `\` separators. A drive
/// form (a leading slash followed by `X:`) drops the leading slash `"/C:/x"` →
/// `"C:\x"`; a non-empty authority becomes a UNC prefix (`file://srv/share` →
/// `\\srv\share`).
fn uri_to_path(host: &str, path: &str) -> PathBuf {
    let stem = path.strip_prefix('/').unwrap_or(path);
    let is_drive = {
        let b = stem.as_bytes();
        b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()
    };
    if is_drive {
        return PathBuf::from(stem.replace('/', "\\"));
    }
    if host.is_empty() {
        PathBuf::from(path.replace('/', "\\"))
    } else {
        PathBuf::from(format!("\\\\{host}{}", path.replace('/', "\\")))
    }
}

/// Percent-decode a URI component as UTF-8. Invalid escapes are kept verbatim
/// and invalid UTF-8 is replaced, so a malformed report degrades rather than
/// failing.
fn percent_decode(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of a single hex digit.
fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build an OSC 7 report terminated by BEL.
    fn osc7_bel(uri: &str) -> Vec<u8> {
        let mut bytes = vec![0x1b, b']', b'7', b';'];
        bytes.extend_from_slice(uri.as_bytes());
        bytes.push(0x07);
        bytes
    }

    /// The basic report: `file:///C:/a/b` → `C:\a\b`.
    #[test]
    fn parses_a_drive_path_terminated_by_bel() {
        let mut scanner = Osc7Scanner::new();
        assert_eq!(
            scanner.feed(&osc7_bel("file:///C:/a/b")),
            Some(PathBuf::from("C:\\a\\b"))
        );
    }

    /// `ESC \` (ST) is accepted as a terminator too.
    #[test]
    fn parses_a_path_terminated_by_st() {
        let mut scanner = Osc7Scanner::new();
        let mut bytes = vec![0x1b, b']', b'7', b';'];
        bytes.extend_from_slice(b"file:///C:/x");
        bytes.extend_from_slice(b"\x1b\\");
        assert_eq!(scanner.feed(&bytes), Some(PathBuf::from("C:\\x")));
    }

    /// A report split across chunks (mid-ESC, mid-payload, mid-terminator) is
    /// still parsed.
    #[test]
    fn is_chunk_boundary_safe() {
        let mut scanner = Osc7Scanner::new();
        let bytes = osc7_bel("file:///C:/dir with space");
        // Split after `ESC`, mid-URI, and before the BEL.
        assert_eq!(scanner.feed(&bytes[..1]), None);
        assert_eq!(scanner.feed(&bytes[1..10]), None);
        assert_eq!(scanner.feed(&bytes[10..bytes.len() - 1]), None);
        assert_eq!(
            scanner.feed(&bytes[bytes.len() - 1..]),
            Some(PathBuf::from("C:\\dir with space"))
        );
    }

    /// Percent escapes are decoded as UTF-8 (both `%20` and a multi-byte run).
    #[test]
    fn percent_decodes_as_utf8() {
        let mut scanner = Osc7Scanner::new();
        assert_eq!(
            scanner.feed(&osc7_bel("file:///C:/a%20b")),
            Some(PathBuf::from("C:\\a b"))
        );
        assert_eq!(
            scanner.feed(&osc7_bel("file:///C:/caf%C3%A9")),
            Some(PathBuf::from("C:\\caf\u{e9}"))
        );
    }

    /// An empty host is accepted (the `file:///` three-slash form).
    #[test]
    fn accepts_an_empty_host() {
        let mut scanner = Osc7Scanner::new();
        assert_eq!(
            scanner.feed(&osc7_bel("file:///E:/x")),
            Some(PathBuf::from("E:\\x"))
        );
    }

    /// A non-empty host becomes a UNC path.
    #[test]
    fn non_empty_host_becomes_unc() {
        let mut scanner = Osc7Scanner::new();
        assert_eq!(
            scanner.feed(&osc7_bel("file://srv/share/x")),
            Some(PathBuf::from("\\\\srv\\share\\x"))
        );
    }

    /// Other OSC codes and non-`file` schemes are ignored.
    #[test]
    fn ignores_other_osc_sequences() {
        let mut scanner = Osc7Scanner::new();
        // OSC 0 (window title).
        let mut title = vec![0x1b, b']', b'0', b';'];
        title.extend_from_slice(b"a title");
        title.push(0x07);
        assert_eq!(scanner.feed(&title), None);
        // OSC 7 with a non-file scheme.
        assert_eq!(scanner.feed(&osc7_bel("http://example.com/x")), None);
        // OSC 7 with no path.
        assert_eq!(scanner.feed(&osc7_bel("file://")), None);
    }

    /// The 4 KiB cap abandons an over-long sequence but the scanner recovers
    /// and parses the next well-formed report.
    #[test]
    fn caps_runaway_sequences_and_recovers() {
        let mut scanner = Osc7Scanner::new();
        let mut runaway = vec![0x1b, b']', b'7', b';'];
        runaway.extend(std::iter::repeat(b'A').take(OSC_CAP + 32));
        assert_eq!(scanner.feed(&runaway), None);
        assert_eq!(
            scanner.feed(&osc7_bel("file:///C:/after")),
            Some(PathBuf::from("C:\\after"))
        );
    }

    /// Ordinary output containing no OSC is ignored, and a stray ESC does not
    /// poison the scanner.
    #[test]
    fn ignores_ordinary_output() {
        let mut scanner = Osc7Scanner::new();
        assert_eq!(scanner.feed(b"PS C:\\Users\\me> "), None);
        // A lone ESC followed by plain text returns to ground.
        assert_eq!(scanner.feed(b"\x1b[31mred\x1b[0m"), None);
        assert_eq!(
            scanner.feed(&osc7_bel("file:///C:/still/works")),
            Some(PathBuf::from("C:\\still\\works"))
        );
    }
}
