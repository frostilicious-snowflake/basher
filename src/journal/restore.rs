//! Journal queries + restore (`:undo`, task 014; DC-024).
//!
//! The read half of DC-024: build the undo list from the journal (recent
//! destructive ops grouped per command, newest first), compose a bounded
//! before-vs-after preview, and restore an op.
//!
//! Restore semantics (DC-024): a **fresh safety snapshot** of the current
//! state is always taken *before* anything is written, so an undo is
//! itself undoable. The restore is then journaled as a new record
//! (`line: "undo: <original line>"`, `author` = who asked), whose tracked
//! files are the fresh pre-undo snapshots — which makes undo chains
//! auditable and a later undo restore exactly the pre-undo state.
//!
//! What restore does per op class:
//! - **delete** (`rm` / `shred`): recreate the file from its blob
//!   (`mkdir -p` parents). A path that exists *again* with *different*
//!   content is a conflict: it is left alone and reported — undo must
//!   never clobber a newer file.
//! - **modify** (editors / `mv` / `cp` / `truncate` / `ln -sf` /
//!   redirects / …): write the blob content back to the path, overwriting
//!   the current content (that is the revert).
//!
//! What `mv`-undo does *and does not do* (deliberate, best-effort):
//! - restores the pre-change *content* to every path that had a blob —
//!   the source gets its content back at its old name;
//! - does **not** delete a target path the `mv` created (it has no
//!   pre-change blob): deleting a file as a side effect of an undo is not
//!   safe, so the target keeps its content.
//!
//! Files whose content was never stored are not restorable and are
//! reported as such: `hash: None` means the file was absent when the
//! command ran (nothing to restore) or was privacy-redacted (content was
//! never stored by design).

use std::io::Read;
use std::path::{Path, PathBuf};

use super::parse;
use super::snapshots;
use super::{Author, Journal, Record, TrackedFile};

/// One tracked file in an op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpFile {
    pub path: String,
    /// sha256 of the stored pre-change blob; `None` = absent at command
    /// time or privacy-redacted (never restorable).
    pub hash: Option<String>,
    /// The post-command fingerprint (task 029): sha256 of the content the
    /// last time basher could observe it after the command ran. `None` on
    /// records written before task 029 (and for files that could not be
    /// observed within the bound) — the restore guard then degrades to
    /// preview-only visibility.
    pub post_hash: Option<String>,
    /// True when the content was privacy-redacted (the name was journaled,
    /// zero bytes were stored).
    pub redacted: bool,
    /// The file's unix permission bits at snapshot time (BR-020); `None`
    /// on Windows and for records written before modes were stored.
    pub mode: Option<u32>,
}

/// The restore class of an op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpClass {
    /// `rm` / `shred`: the file is gone; restore recreates it.
    Delete,
    /// Everything else: the file was modified or moved; restore overwrites
    /// it with the pre-change content.
    Modify,
}

/// One grouped op in the undo list (the list is newest-first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Op {
    /// Stable id: the first 12 hex chars of sha256("ts|line").
    pub id: String,
    /// The command line as journaled (undo records carry `undo: …`).
    pub line: String,
    /// RFC 3339 timestamp of the newest record in the group.
    pub ts: String,
    /// Short local time for display (`14:02` today, `MM-DD HH:MM` older).
    pub time: String,
    pub author: Author,
    pub cwd: Option<String>,
    /// Tracked files of the newest record in the group.
    pub files: Vec<OpFile>,
    /// True when at least one stored blob is a size-capped prefix.
    pub partial: bool,
    pub class: OpClass,
    /// How many consecutive records this group stands for (display:
    /// "(3 saves)").
    pub count: usize,
}

impl Op {
    /// Whether any tracked file has a stored blob (restorable at all).
    #[must_use]
    pub fn has_snapshot(&self) -> bool {
        self.files.iter().any(|f| f.hash.is_some())
    }
}

/// Read the journal file into records, tolerating torn/unparseable lines
/// (they are skipped, exactly like the startup rebuild).
#[must_use]
pub fn load_records(journal_dir: &Path) -> Vec<Record> {
    let path = journal_dir.join("commands.jsonl");
    let Ok(contents) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    contents
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Build the undo list from journal records (file order = chronological):
/// records without tracked files are skipped, consecutive records with the
/// same line are grouped (the *newest* record carries the restore data —
/// the most recent pre-change state), and the result is newest-first,
/// capped at `limit` ops.
#[must_use]
pub fn build_ops(records: &[Record], limit: usize) -> Vec<Op> {
    let mut out: Vec<Op> = Vec::new();
    for record in records.iter().rev() {
        if record.tracked.is_empty() {
            continue;
        }
        if let Some(top) = out.last_mut() {
            if top.line == record.line {
                // Group this older record into the current op. The op was
                // created from the *newest* record of the run, which is
                // what a restore reverts to, so only the count grows.
                top.count += 1;
                continue;
            }
        }
        out.push(Op {
            id: op_id(&record.ts, &record.line),
            line: record.line.clone(),
            ts: record.ts.clone(),
            time: display_time(&record.ts),
            author: record.author,
            cwd: record.cwd.clone(),
            files: record
                .tracked
                .iter()
                .map(|t| tracked_to_op_file(t, &record.redacted))
                .collect(),
            partial: record.partial,
            class: classify(&record.line),
            count: 1,
        });
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn tracked_to_op_file(t: &TrackedFile, redacted: &[String]) -> OpFile {
    OpFile {
        path: t.path.clone(),
        hash: t.hash.clone(),
        post_hash: t.post_hash.clone(),
        redacted: redacted.iter().any(|p| p == &t.path),
        mode: t.mode,
    }
}

/// The restore class of a command line: `rm` / `shred` — seen through the
/// command wrappers of task 077 — delete; everything else modifies (task
/// 137, DC-103 residual).
#[must_use]
pub fn classify(line: &str) -> OpClass {
    if parse::is_delete(line) {
        OpClass::Delete
    } else {
        OpClass::Modify
    }
}

/// A stable, short id for one record: the first 12 hex chars of
/// sha256("ts|line") — unique in practice, quoteable by the `undo` tool.
fn op_id(ts: &str, line: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{ts}|{line}").as_bytes());
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// A short local time for a record timestamp: `14:02` when it is from
/// today (local), `MM-DD HH:MM` otherwise, empty when unparseable.
fn display_time(ts: &str) -> String {
    let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) else {
        return String::new();
    };
    let local = dt.with_timezone(&chrono::Local);
    let today = chrono::Local::now().date_naive();
    if local.naive_local().date() == today {
        local.format("%H:%M").to_string()
    } else {
        local.format("%m-%d %H:%M").to_string()
    }
}

/// The visual role of one preview line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    /// A file header (the path being previewed).
    Header,
    /// A line only in the pre-change content (`- …`).
    Removed,
    /// A line only in the current content (`+ …`).
    Added,
    /// An unchanged context marker (`…` between changed runs).
    Context,
    /// A dim note (partial, redacted, missing, too large, …).
    Note,
    /// A file in the deletion list.
    File,
}

/// A bounded before-vs-after preview of an op.
///
/// For **delete** ops this is the file list (what would be recreated); for
/// **modify** ops a line diff of stored-before vs current, capped at
/// [`PREVIEW_CHANGED_LINES`] changed lines. The preview is read-only and
/// bounded: at most [`PREVIEW_FILE_BYTES`] per side are read, and the diff
/// refuses inputs larger than [`PREVIEW_MAX_DIFF_LINES`] lines per side.
#[must_use]
pub fn preview(op: &Op, snapshots_dir: &Path) -> Vec<(PreviewKind, String)> {
    const PREVIEW_FILE_BYTES: u64 = 64 * 1024;
    const PREVIEW_MAX_DIFF_LINES: usize = 2000;

    if op.class == OpClass::Delete {
        // Deletions: the file list (the card's "for deletions, show the
        // file list").
        let mut out = Vec::new();
        for file in &op.files {
            match &file.hash {
                Some(_) => out.push((PreviewKind::File, file.path.clone())),
                None if file.redacted => out.push((
                    PreviewKind::Note,
                    crate::i18n::ta(
                        "restore-redacted-content-was-never-stored",
                        &[("arg1", format!("{}", file.path))],
                    ),
                )),
                None => out.push((
                    PreviewKind::Note,
                    crate::i18n::ta(
                        "restore-no-snapshot-was-absent-at-command-time",
                        &[("arg1", format!("{}", file.path))],
                    ),
                )),
            }
        }
        if op.partial {
            out.push((
                PreviewKind::Note,
                crate::i18n::t("restore-partial-snapshot-only-the-first-bytes-were").to_owned(),
            ));
        }
        return out;
    }

    let mut out = Vec::new();
    let mut changed = 0usize;
    let cap = PREVIEW_CHANGED_LINES;
    for file in &op.files {
        out.push((PreviewKind::Header, file.path.clone()));
        if file.redacted {
            out.push((
                PreviewKind::Note,
                crate::i18n::t("restore-redacted-content-was-never-stored-not-restorable")
                    .to_owned(),
            ));
            continue;
        }
        let Some(hash) = &file.hash else {
            out.push((
                PreviewKind::Note,
                crate::i18n::t("restore-no-snapshot-was-absent-at-command-time-2").to_owned(),
            ));
            continue;
        };
        let before = match snapshots::read_blob(snapshots_dir, hash) {
            Ok(bytes) => bytes,
            Err(err) => {
                out.push((
                    PreviewKind::Note,
                    crate::i18n::ta(
                        "restore-snapshot-missing-from-disk-err",
                        &[("err", format!("{err}"))],
                    ),
                ));
                continue;
            }
        };
        let (after, after_note) = read_capped(Path::new(&file.path), PREVIEW_FILE_BYTES);

        let before_text = String::from_utf8_lossy(&before).to_string();
        let after_text = String::from_utf8_lossy(&after).to_string();
        let before_lines: Vec<&str> = before_text.lines().collect();
        let after_lines: Vec<&str> = after_text.lines().collect();
        if before_lines.len() > PREVIEW_MAX_DIFF_LINES || after_lines.len() > PREVIEW_MAX_DIFF_LINES
        {
            out.push((
                PreviewKind::Note,
                crate::i18n::t("restore-content-too-large-for-a-preview").to_owned(),
            ));
            continue;
        }
        if before == after {
            out.push((
                PreviewKind::Note,
                crate::i18n::t("restore-no-change-since-the-snapshot").to_owned(),
            ));
            continue;
        }
        if let Some(note) = after_note {
            out.push((PreviewKind::Note, note));
        }
        for (kind, text) in diff_bounded(&before_lines, &after_lines) {
            if matches!(kind, PreviewKind::Removed | PreviewKind::Added) {
                changed += 1;
                if changed > cap {
                    out.push((
                        PreviewKind::Note,
                        crate::i18n::ta(
                            "restore-more-changed-lines-not-shown-changed-total",
                            &[("changed", format!("{changed}"))],
                        ),
                    ));
                    break;
                }
            }
            out.push((kind, text));
        }
        if op.partial {
            out.push((
                PreviewKind::Note,
                crate::i18n::t("restore-partial-snapshot-only-the-first-bytes-were-2").to_owned(),
            ));
        }
    }
    out
}

/// How many changed lines a preview shows at most (the card's "~20 lines").
const PREVIEW_CHANGED_LINES: usize = 20;

/// Read at most `cap` bytes of `path`; `None` when the file is missing.
fn read_capped(path: &Path, cap: u64) -> (Vec<u8>, Option<String>) {
    let Ok(mut file) = std::fs::File::open(path) else {
        return (
            Vec::new(),
            Some(crate::i18n::t("restore-file-is-currently-missing").to_owned()),
        );
    };
    let mut buf = Vec::with_capacity(cap as usize);
    let mut read = 0u64;
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let want = ((cap - read) as usize).min(chunk.len());
        if want == 0 {
            break;
        }
        let Ok(n) = file.read(&mut chunk[..want]) else {
            break;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        read += n as u64;
        if read >= cap {
            break;
        }
    }
    let note = if read >= cap {
        Some(crate::i18n::ta(
            "restore-only-the-first-bytes-are-shown",
            &[("arg1", format!("{}", human_bytes(cap)))],
        ))
    } else {
        None
    };
    (buf, note)
}

fn human_bytes(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// A bounded line diff (LCS) of `before` vs `after`: `- …` for removed
/// lines, `+ …` for added lines, a single `…` context marker between
/// changed runs. The dynamic program is O(n·m) in lines, which is why the
/// caller bounds the inputs first.
fn diff_bounded(before: &[&str], after: &[&str]) -> Vec<(PreviewKind, String)> {
    let (n, m) = (before.len(), after.len());
    // dp[i][j] = LCS length of before[i..] and after[j..].
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if before[i] == after[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out: Vec<(PreviewKind, String)> = Vec::new();
    let mut in_run = false;
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if before[i] == after[j] {
            in_run = false;
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            push_change(&mut out, &mut in_run, (PreviewKind::Removed, before[i]));
            i += 1;
        } else {
            push_change(&mut out, &mut in_run, (PreviewKind::Added, after[j]));
            j += 1;
        }
    }
    while i < n {
        push_change(&mut out, &mut in_run, (PreviewKind::Removed, before[i]));
        i += 1;
    }
    while j < m {
        push_change(&mut out, &mut in_run, (PreviewKind::Added, after[j]));
        j += 1;
    }
    out
}

/// Append one changed line, inserting a single `…` context marker when a
/// new changed run starts (unchanged lines in between are elided).
fn push_change(out: &mut Vec<(PreviewKind, String)>, in_run: &mut bool, line: (PreviewKind, &str)) {
    if !*in_run {
        if !out.is_empty() {
            out.push((PreviewKind::Context, "…".to_owned()));
        }
        *in_run = true;
    }
    out.push((line.0, line.1.to_owned()));
}

/// The maximum file size the fingerprint observes (the same bound as the
/// synchronous snapshot half: a larger file cannot be compared honestly,
/// so it degrades to preview-only).
const FINGERPRINT_MAX_BYTES: u64 = snapshots::SYNC_SNAPSHOT_MAX_BYTES;

/// The result of comparing an op's tracked files against the record's
/// post-command fingerprints (task 029, DC-024).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriftReport {
    /// Files whose current content differs from the fingerprint.
    pub drifted: Vec<String>,
    /// Files with a fingerprint that are now missing.
    pub missing: Vec<String>,
    /// Files with no fingerprint (records written before task 029, or
    /// files too large to observe): degraded to preview-only visibility,
    /// never a warning.
    pub unverified: Vec<String>,
}

impl DriftReport {
    /// True when basher observed no external change (the silent path).
    #[must_use]
    pub fn clean(&self) -> bool {
        self.drifted.is_empty() && self.missing.is_empty()
    }

    /// A one-line summary for notices and tool output.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.drifted.is_empty() {
            parts.push(crate::i18n::ta(
                "restore-changed-outside-basher",
                &[("arg1", format!("{}", self.drifted.join(", ")))],
            ));
        }
        if !self.missing.is_empty() {
            parts.push(crate::i18n::ta(
                "restore-deleted-outside-basher",
                &[("arg1", format!("{}", self.missing.join(", ")))],
            ));
        }
        parts.join("; ")
    }
}

/// Compare every tracked file of `op` against its post-command
/// fingerprint. The fingerprint means "what the file looked like when we
/// last could observe it", so an edit that landed before the observation
/// is part of the baseline and is *not* drift.
#[must_use]
pub fn check_drift(op: &Op) -> DriftReport {
    let mut report = DriftReport::default();
    for file in &op.files {
        // Redacted content was never observed by design.
        if file.redacted {
            report.unverified.push(file.path.clone());
            continue;
        }
        let Some(post) = &file.post_hash else {
            report.unverified.push(file.path.clone());
            continue;
        };
        let path = Path::new(&file.path);
        match snapshots::hash_bounded(path, FINGERPRINT_MAX_BYTES) {
            Some(hash) if &hash == post => {}
            Some(_) => report.drifted.push(file.path.clone()),
            // Exists but cannot be hashed within the bound (it grew past
            // it): the content certainly changed since the fingerprint.
            None if path.exists() => report.drifted.push(file.path.clone()),
            None => report.missing.push(file.path.clone()),
        }
    }
    report
}

/// The restore gate (task 029): what an `r` press should do for an op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// No observed external change (or verification is off): restore now,
    /// silently — the common case.
    Proceed,
    /// The current content differs from the post-command fingerprint:
    /// show the hard warning; a second explicit confirmation is required.
    Warn(DriftReport),
}

/// Gate one restore: with verification off (the config escape hatch) the
/// old behavior is preserved; otherwise a drifted op requires the warning
/// + double-confirm, while a clean op restores silently.
#[must_use]
pub fn gate(op: &Op, verify_external: bool) -> Gate {
    if !verify_external {
        return Gate::Proceed;
    }
    let drift = check_drift(op);
    if drift.clean() {
        Gate::Proceed
    } else {
        Gate::Warn(drift)
    }
}

/// The hard warning line (task 029), verbatim per the card:
/// `⚠ edited outside basher since 14:02 — restoring discards those changes`.
#[must_use]
pub fn warning_line(op: &Op) -> String {
    let time = if op.time.is_empty() {
        op.ts.as_str()
    } else {
        op.time.as_str()
    };
    crate::i18n::ta(
        "restore-edited-outside-basher-since-time-restoring-discards",
        &[("time", format!("{time}"))],
    )
}

/// One dim line per drifted/missing file, naming the drift (the warning
/// view's detail).
#[must_use]
pub fn drift_details(drift: &DriftReport) -> Vec<String> {
    let mut out = Vec::new();
    for path in &drift.drifted {
        out.push(crate::i18n::ta(
            "restore-path-changed-outside-basher",
            &[("path", format!("{path}"))],
        ));
    }
    for path in &drift.missing {
        out.push(crate::i18n::ta(
            "restore-path-deleted-outside-basher",
            &[("path", format!("{path}"))],
        ));
    }
    out
}

/// The outcome of a restore: every file's fate is reported as data. The
/// op is "ok" when nothing failed and nothing conflicted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RestoreReport {
    /// Files written (recreated, or overwritten with pre-change content).
    pub restored: Vec<String>,
    /// Delete targets that already existed *with the same content* (no-op).
    pub unchanged: Vec<String>,
    /// Delete targets that exist *with different content*: left alone and
    /// reported (undo must never clobber a newer file).
    pub conflicts: Vec<String>,
    /// Files with no stored blob (absent at command time): nothing to do.
    pub missing: Vec<String>,
    /// Files whose content was privacy-redacted: never restorable.
    pub redacted: Vec<String>,
    /// `(path, error)` for writes that failed (missing blob, I/O, …).
    pub failed: Vec<(String, String)>,
    /// True when any restored content came from a size-capped (partial)
    /// snapshot.
    pub partial: bool,
}

impl RestoreReport {
    /// Whether the restore completed without failures or conflicts.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.failed.is_empty() && self.conflicts.is_empty()
    }

    /// A one-line human summary for notices and tool output.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.restored.is_empty() {
            parts.push(crate::i18n::ta(
                "restore-restored",
                &[("arg1", format!("{}", self.restored.join(", ")))],
            ));
        }
        if !self.unchanged.is_empty() {
            parts.push(crate::i18n::ta(
                "restore-unchanged",
                &[("arg1", format!("{}", self.unchanged.join(", ")))],
            ));
        }
        if !self.missing.is_empty() {
            parts.push(crate::i18n::ta(
                "restore-no-snapshot-for",
                &[("arg1", format!("{}", self.missing.join(", ")))],
            ));
        }
        if !self.redacted.is_empty() {
            parts.push(crate::i18n::ta(
                "restore-redacted-not-restorable",
                &[("arg1", format!("{}", self.redacted.join(", ")))],
            ));
        }
        if !self.conflicts.is_empty() {
            parts.push(crate::i18n::ta(
                "restore-conflict-file-re-created-since-left-alone",
                &[("arg1", format!("{}", self.conflicts.join(", ")))],
            ));
        }
        for (path, err) in &self.failed {
            parts.push(format!("{path}: {err}"));
        }
        if self.partial {
            parts.push(crate::i18n::t("restore-partial-snapshot-prefix-only").to_owned());
        }
        if parts.is_empty() {
            crate::i18n::t("restore-nothing-to-restore").to_owned()
        } else {
            parts.join(" · ")
        }
    }
}

/// Restore `op`: (1) take a fresh safety snapshot of the *current* state
/// (so the undo is itself undoable), (2) write the blobs back, (3) journal
/// the undo (`line: "undo: …"`, `author`) carrying the fresh snapshots.
///
/// Never panics; per-file problems are collected in the report. The only
/// `Err` is a failure to journal the undo after the restore was applied.
pub fn restore(journal: &Journal, op: &Op, author: Author) -> Result<RestoreReport, String> {
    let snap_dir = journal.snapshots_dir();
    let cap = journal.config().max_snapshot_bytes;

    // (1) Fresh safety snapshot of the *current* (pre-undo) state. This
    //     runs before any restore write, so the undo record below always
    //     captures what existed *before* this undo (DC-024: undo is
    //     itself undoable).
    let mut fresh: Vec<TrackedFile> = Vec::new();
    let mut fresh_partial = false;
    let mut fresh_redacted: Vec<String> = Vec::new();
    for file in &op.files {
        let path = PathBuf::from(&file.path);
        if parse::is_privacy_excluded(&path) {
            // The name is journaled, zero bytes are stored.
            fresh_redacted.push(file.path.clone());
            fresh.push(TrackedFile {
                path: file.path.clone(),
                hash: None,
                post_hash: None,
                mode: None,
            });
            continue;
        }
        let mode = std::fs::metadata(&path)
            .ok()
            .and_then(|meta| snapshots::mode(&meta));
        match snapshots::snapshot(snap_dir, &path, cap) {
            Ok(Some(outcome)) => {
                fresh_partial = fresh_partial || outcome.partial;
                fresh.push(TrackedFile {
                    path: file.path.clone(),
                    hash: Some(outcome.hash),
                    post_hash: None,
                    mode,
                });
            }
            // Absent (e.g. an `rm` target that is still gone) or snapshot
            // failure: the undo is still journaled.
            Ok(None) | Err(_) => fresh.push(TrackedFile {
                path: file.path.clone(),
                hash: None,
                post_hash: None,
                mode,
            }),
        }
    }

    // (2) The restore itself.
    let mut report = RestoreReport::default();
    for file in &op.files {
        let path = PathBuf::from(&file.path);
        let Some(hash) = &file.hash else {
            if file.redacted {
                report.redacted.push(file.path.clone());
            } else {
                report.missing.push(file.path.clone());
            }
            continue;
        };
        let content = match snapshots::read_blob(snap_dir, hash) {
            Ok(content) => content,
            Err(err) => {
                report.failed.push((
                    file.path.clone(),
                    crate::i18n::ta("restore-snapshot-missing-err", &[("err", format!("{err}"))]),
                ));
                continue;
            }
        };
        if op.partial {
            report.partial = true;
        }
        match op.class {
            OpClass::Delete => {
                // Recreate — but never clobber a file that was created
                // again in the meantime with different content.
                if path.exists() {
                    let same = std::fs::read(&path).is_ok_and(|current| current == content);
                    if same {
                        report.unchanged.push(file.path.clone());
                    } else {
                        report.conflicts.push(file.path.clone());
                    }
                    continue;
                }
                match write_with_parents(&path, &content, file.mode) {
                    Ok(()) => report.restored.push(file.path.clone()),
                    Err(err) => report.failed.push((
                        file.path.clone(),
                        crate::i18n::ta("restore-write-failed-err", &[("err", format!("{err}"))]),
                    )),
                }
            }
            // Modify (editors / mv / cp / truncate / redirects / …): the
            // overwrite *is* the revert. For `mv` this puts the content
            // back at the old name; a target the `mv` created (no
            // pre-change blob) is deliberately left in place — an undo
            // never deletes a file as a side effect.
            OpClass::Modify => match write_with_parents(&path, &content, file.mode) {
                Ok(()) => report.restored.push(file.path.clone()),
                Err(err) => report.failed.push((
                    file.path.clone(),
                    crate::i18n::ta("restore-write-failed-err-2", &[("err", format!("{err}"))]),
                )),
            },
        }
    }

    // (2b) Post-restore fingerprint (task 029): the undo record's
    //      `post_hash` is the state this restore just produced, so undoing
    //      the undo is compared clean (no spurious warning).
    for tracked in &mut fresh {
        if tracked.hash.is_some() {
            tracked.post_hash = snapshots::hash_bounded(
                Path::new(&tracked.path),
                snapshots::SYNC_SNAPSHOT_MAX_BYTES,
            );
        }
    }

    // (3) Journal the undo: the record carries the fresh pre-undo
    //     snapshots, so a later undo restores exactly this state (undo
    //     chains are auditable, DC-024).
    let record = Record {
        ts: chrono::Utc::now().to_rfc3339(),
        session: journal.session().to_owned(),
        cwd: op.cwd.clone(),
        line: crate::i18n::ta("restore-undo", &[("arg1", format!("{}", op.line))]),
        author,
        tracked: fresh,
        partial: fresh_partial,
        redacted: fresh_redacted,
    };
    journal.append_record(&record).map_err(|err| {
        crate::i18n::ta(
            "restore-restore-applied-but-the-undo-was-not",
            &[("err", format!("{err}"))],
        )
    })?;

    Ok(report)
}

/// Write `content` to `path`, creating parent directories as needed
/// (`rm` of a file in a since-deleted directory still restores), then put
/// the snapshot's permission bits back (BR-020: content alone loses `+x`).
fn write_with_parents(path: &Path, content: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path, content)?;
    snapshots::set_mode(path, mode)
}

#[cfg(test)]
mod tests {
    use super::super::JournalConfig;
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "basher-restore-{}-{nanos}-{name}",
            std::process::id()
        ))
    }

    fn setup(name: &str) -> (Journal, PathBuf, PathBuf) {
        let base = temp_dir(name);
        let journal = Journal::open(
            base.join("journal"),
            base.join("snapshots"),
            JournalConfig::default(),
        )
        .unwrap();
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        (journal, base, work)
    }

    fn record(line: &str, tracked: Vec<&str>, hash: Option<&str>) -> Record {
        Record {
            ts: "2026-11-07T14:02:00Z".to_owned(),
            session: "s".to_owned(),
            cwd: None,
            line: line.to_owned(),
            author: Author::Human,
            tracked: tracked
                .iter()
                .map(|path| TrackedFile {
                    path: (*path).to_owned(),
                    hash: hash.map(str::to_owned),
                    post_hash: None,
                    mode: None,
                })
                .collect(),
            partial: false,
            redacted: Vec::new(),
        }
    }

    #[test]
    fn build_ops_skips_untracked_and_orders_newest_first() {
        let a = "/w/a.txt".to_owned();
        let b = "/w/b.txt".to_owned();
        let records = vec![
            record("ls -la", Vec::new(), None),
            record("rm a.txt", vec![&a], Some("h1")),
            record("rm b.txt", vec![&b], Some("h2")),
        ];
        let ops = build_ops(&records, 10);
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].line, "rm b.txt");
        assert_eq!(ops[1].line, "rm a.txt");
        assert!(ops[0].has_snapshot());
    }

    #[test]
    fn build_ops_groups_consecutive_identical_lines() {
        let f = "/w/f.txt".to_owned();
        let records = vec![
            record("echo x > f.txt", vec![&f], Some("h1")),
            record("echo x > f.txt", vec![&f], Some("h2")),
            record("echo x > f.txt", vec![&f], Some("h3")),
            record("ls", Vec::new(), None),
            record("echo y > f.txt", vec![&f], Some("h4")),
        ];
        let ops = build_ops(&records, 10);
        // Two groups: the single newest echo, then the triple.
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].count, 1);
        assert_eq!(ops[0].files[0].hash.as_deref(), Some("h4"));
        assert_eq!(ops[1].count, 3);
        // The newest record in the group carries the restore data.
        assert_eq!(ops[1].files[0].hash.as_deref(), Some("h3"));
    }

    #[test]
    fn build_ops_respects_the_limit() {
        let records: Vec<Record> = (0..30)
            .map(|i| {
                let f = format!("/w/f{i}.txt");
                record(&format!("rm f{i}.txt"), vec![&f], Some("h"))
            })
            .collect();
        assert_eq!(build_ops(&records, 5).len(), 5);
    }

    #[test]
    fn classify_deletes_and_modifies() {
        assert_eq!(classify("rm -rf build"), OpClass::Delete);
        assert_eq!(classify("shred secret.txt"), OpClass::Delete);
        assert_eq!(classify("/bin/rm x.txt"), OpClass::Delete);
        assert_eq!(classify("mv a b"), OpClass::Modify);
        assert_eq!(classify("nano notes.md"), OpClass::Modify);
        assert_eq!(classify("echo x > f.txt"), OpClass::Modify);
        assert_eq!(classify("undo: rm x"), OpClass::Modify);
    }

    #[test]
    fn classify_sees_through_wrappers() {
        // Task 137, DC-103: a wrapped delete is a delete, not an edit.
        assert_eq!(classify("sudo rm -f f.txt"), OpClass::Delete);
        assert_eq!(classify("sudo -u alice shred f.txt"), OpClass::Delete);
        assert_eq!(classify("env FOO=1 rm f.txt"), OpClass::Delete);
        assert_eq!(classify("nohup rm f.txt"), OpClass::Delete);
        assert_eq!(classify("timeout 5 rm f.txt"), OpClass::Delete);
        assert_eq!(classify("sh -c 'rm f.txt'"), OpClass::Delete);
        assert_eq!(classify("bash -c \"rm f.txt\""), OpClass::Delete);
        assert_eq!(classify("eval 'rm f.txt'"), OpClass::Delete);
        assert_eq!(classify("xargs rm"), OpClass::Delete);
        assert_eq!(classify("doas rm f.txt"), OpClass::Delete);
        assert_eq!(classify("docker exec ctr rm f.txt"), OpClass::Delete);
        assert_eq!(classify("rm a.txt; touch b.txt"), OpClass::Delete);
        // Wrappers around non-deletes stay edits.
        assert_eq!(classify("sudo nano f.txt"), OpClass::Modify);
        assert_eq!(classify("env FOO=1 cp a b"), OpClass::Modify);
        assert_eq!(classify("command -v rm"), OpClass::Modify);
        assert_eq!(classify("sh script.sh"), OpClass::Modify);
        assert_eq!(classify("sudo -v"), OpClass::Modify);
    }

    /// BR-020: an executable restored with `:undo` comes back executable.
    /// Content alone loses the mode, so the snapshot stores the permission
    /// bits and the restore reapplies them — for a recreated `rm` target
    /// and for an overwritten file alike.
    #[cfg(unix)]
    #[test]
    fn restore_puts_back_the_permissions() {
        use std::os::unix::fs::PermissionsExt;

        fn mode_of(path: &Path) -> u32 {
            std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
        }

        let (journal, base, work) = setup("mode");
        let exe = work.join("run.sh");
        std::fs::write(&exe, b"#!/bin/sh\necho hi\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 1. `rm` deletes the file; the recreate must not fall back to the
        //    umask default (0644).
        journal.process("rm run.sh", Some(work.clone()), Author::Human);
        std::fs::remove_file(&exe).unwrap();
        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok(), "report: {}", report.summary());
        assert_eq!(mode_of(&exe), 0o755);

        // 2. A command that replaces the content *and* the mode (`cp`-like);
        //    the undo puts both back.
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o600)).unwrap();
        journal.process("cp fresh.sh run.sh", Some(work.clone()), Author::Human);
        std::fs::write(&exe, b"fresh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o644)).unwrap();
        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok(), "report: {}", report.summary());
        assert_eq!(std::fs::read(&exe).unwrap(), b"#!/bin/sh\necho hi\n");
        assert_eq!(mode_of(&exe), 0o600);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_recreates_a_deleted_file_including_parents() {
        let (journal, base, work) = setup("rm-recreate");
        let target = work.join("sub/deep/gone.txt");
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&target, b"precious").unwrap();
        journal.process("rm sub/deep/gone.txt", Some(work.clone()), Author::Human);
        let _ = std::fs::remove_dir_all(work.join("sub"));

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        assert_eq!(ops.len(), 1);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok(), "report: {}", report.summary());
        assert_eq!(report.restored, vec![target.display().to_string()]);
        assert_eq!(std::fs::read(&target).unwrap(), b"precious");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The owner's report (2026-11-13, task 076/DC-065): an AI's
    /// `cat >> file << 'EOF'` append and a `sed -i` edit were journalled but
    /// never reached the undo list — the whole line was discarded (`;` inside
    /// the heredoc *body*, and `sed` was not a class at all). Both must now be
    /// listed *and* restorable.
    #[test]
    fn a_heredoc_append_and_an_in_place_edit_are_undoable() {
        let (journal, base, work) = setup("owner-report");
        let zshrc = work.join("zshrc");
        std::fs::write(&zshrc, b"# original\n").unwrap();

        // 1. The heredoc append (its body is a shell script full of `;`).
        let append = "cat >> zshrc << 'EOF'\n\n# Colored prompt\n\
                      if [ \"$USER\" = root ]; then\n  PS1='red'\nfi\nEOF";
        journal.process(append, Some(work.clone()), Author::Ai);
        std::fs::write(&zshrc, b"# original\n\n# Colored prompt\n").unwrap();

        // 2. The in-place edit.
        let sed_line = "sed -i '' 's|# original|# edited|' zshrc";
        journal.process(sed_line, Some(work.clone()), Author::Ai);
        std::fs::write(&zshrc, b"# edited\n\n# Colored prompt\n").unwrap();

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        assert_eq!(ops.len(), 2, "both commands are undoable now");
        assert!(ops.iter().all(Op::has_snapshot), "both carry a blob");
        assert_eq!(ops[0].line, sed_line, "newest first");
        assert!(ops.iter().all(|op| op.author == Author::Ai));

        // Undoing the edit restores the file as the append left it.
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok(), "report: {}", report.summary());
        assert_eq!(
            std::fs::read(&zshrc).unwrap(),
            b"# original\n\n# Colored prompt\n"
        );

        // The append op is still there and restores the pre-append state.
        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        let append_op = ops
            .iter()
            .find(|op| op.line.starts_with("cat >> zshrc"))
            .expect("the append op is undoable");
        assert_eq!(append_op.class, OpClass::Modify);
        let report = restore(&journal, append_op, Author::Human).unwrap();
        assert!(report.ok(), "report: {}", report.summary());
        assert_eq!(std::fs::read(&zshrc).unwrap(), b"# original\n");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 077 (DC-103): one op per new family is *listed* (a tracked file
    /// with a stored blob) **and** restorable. `sudo rm` (a wrapper),
    /// `sh -c 'rm …'` (a re-planned string), `tee` and `dd of=` (new write
    /// classes), and a `patch` whose target comes from the diff it read.
    #[test]
    fn the_wrapper_and_new_class_families_are_undoable() {
        let (journal, base, work) = setup("families");

        // 1. A destructive command behind a wrapper.
        let wrapped = work.join("wrapped.txt");
        std::fs::write(&wrapped, b"wrapped v1").unwrap();
        journal.process("sudo rm wrapped.txt", Some(work.clone()), Author::Ai);
        std::fs::remove_file(&wrapped).unwrap();

        // 2. A `-c` string.
        let shelled = work.join("shelled.txt");
        std::fs::write(&shelled, b"shelled v1").unwrap();
        journal.process("sh -c 'rm shelled.txt'", Some(work.clone()), Author::Ai);
        std::fs::remove_file(&shelled).unwrap();

        // 3. `tee` and `dd of=` modify in place.
        let teed = work.join("teed.txt");
        std::fs::write(&teed, b"teed v1").unwrap();
        journal.process("echo v2 | tee teed.txt", Some(work.clone()), Author::Ai);
        std::fs::write(&teed, b"teed v2\n").unwrap();
        let imaged = work.join("image.img");
        std::fs::write(&imaged, b"image v1").unwrap();
        journal.process(
            "dd if=/dev/zero of=image.img bs=1",
            Some(work.clone()),
            Author::Ai,
        );
        std::fs::write(&imaged, b"image v2").unwrap();

        // 4. `patch` reads its diff for the file it writes.
        let patched = work.join("patched.txt");
        std::fs::write(&patched, b"patched v1\n").unwrap();
        std::fs::write(
            work.join("d.diff"),
            "--- patched.txt\n+++ patched.txt\n@@ -1 +1 @@\n-patched v1\n+patched v2\n",
        )
        .unwrap();
        journal.process("patch -i d.diff", Some(work.clone()), Author::Ai);
        std::fs::write(&patched, b"patched v2\n").unwrap();

        // Every family is listed with a stored blob...
        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        assert_eq!(
            ops.len(),
            5,
            "five ops: {:?}",
            ops.iter().map(|o| &o.line).collect::<Vec<_>>()
        );
        assert!(ops.iter().all(Op::has_snapshot), "each op carries a blob");
        assert!(
            ops.iter().any(|o| o.line == "sudo rm wrapped.txt"),
            "the wrapped rm is listed"
        );

        // ...and restores the pre-change content for each.
        for (line, path, before) in [
            ("patch -i d.diff", &patched, b"patched v1\n".as_slice()),
            ("sudo rm wrapped.txt", &wrapped, b"wrapped v1".as_slice()),
            ("sh -c 'rm shelled.txt'", &shelled, b"shelled v1".as_slice()),
            ("echo v2 | tee teed.txt", &teed, b"teed v1".as_slice()),
            (
                "dd if=/dev/zero of=image.img bs=1",
                &imaged,
                b"image v1".as_slice(),
            ),
        ] {
            let op = ops
                .iter()
                .find(|o| o.line == line)
                .unwrap_or_else(|| panic!("op {line:?} missing"));
            let report = restore(&journal, op, Author::Human).unwrap();
            assert!(report.ok(), "{line}: {}", report.summary());
            assert_eq!(std::fs::read(path).unwrap(), before, "line {line:?}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_reverts_a_modified_file_and_undoes_itself() {
        let (journal, base, work) = setup("revert");
        let file = work.join("f.txt");
        std::fs::write(&file, b"v1").unwrap();
        // The redirect op snapshots the pre-change v1.
        journal.process("echo v2 > f.txt", Some(work.clone()), Author::Human);
        std::fs::write(&file, b"v2").unwrap();

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok());
        assert_eq!(std::fs::read(&file).unwrap(), b"v1");

        // The undo is journaled, and its tracked blob is the *pre-undo*
        // state (v2) — proving the safety snapshot ran before the restore.
        let records = load_records(journal.journal_dir());
        let undo_record = records
            .iter()
            .find(|r| r.line == "undo: echo v2 > f.txt")
            .expect("the undo is journaled");
        assert_eq!(undo_record.author, Author::Human);
        let hash = undo_record.tracked[0].hash.clone().unwrap();
        let blob = base.join("snapshots").join(&hash[..2]).join(&hash[2..]);
        assert_eq!(std::fs::read(&blob).unwrap(), b"v2");

        // Undo of the undo: restores v2.
        let chain_ops = build_ops(&records, 10);
        assert_eq!(chain_ops[0].line, "undo: echo v2 > f.txt");
        let report2 = restore(&journal, &chain_ops[0], Author::Human).unwrap();
        assert!(report2.ok());
        assert_eq!(std::fs::read(&file).unwrap(), b"v2");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_never_clobbers_a_recreated_delete_target() {
        let (journal, base, work) = setup("conflict");
        let file = work.join("f.txt");
        std::fs::write(&file, b"original").unwrap();
        journal.process("rm f.txt", Some(work.clone()), Author::Human);
        std::fs::remove_file(&file).unwrap();
        // The user recreates the file with new content before the undo.
        std::fs::write(&file, b"brand new").unwrap();

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(!report.ok());
        assert_eq!(report.conflicts, vec![file.display().to_string()]);
        assert!(report.restored.is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), b"brand new");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_recreates_a_same_content_delete_target_as_noop() {
        let (journal, base, work) = setup("same-content");
        let file = work.join("f.txt");
        std::fs::write(&file, b"same").unwrap();
        journal.process("rm f.txt", Some(work.clone()), Author::Human);
        std::fs::write(&file, b"same").unwrap();

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok());
        assert_eq!(report.unchanged, vec![file.display().to_string()]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_reports_redacted_and_missing_files() {
        let (journal, base, work) = setup("redacted");
        let env = work.join(".env");
        std::fs::write(&env, b"SECRET=1").unwrap();
        journal.process("rm .env gone.txt", Some(work.clone()), Author::Human);

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        assert_eq!(ops[0].files.len(), 2);
        assert!(ops[0].files[0].redacted);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok());
        assert!(report.restored.is_empty());
        assert!(report.redacted.iter().any(|p| p.ends_with(".env")));
        assert!(report.missing.iter().any(|p| p.ends_with("gone.txt")));
        // Nothing was written.
        assert!(!work.join("gone.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_flags_partial_content() {
        let (_journal, base, work) = setup("partial");
        let file = work.join("big.bin");
        let content: Vec<u8> = (0..300u16).map(|i| (i % 251) as u8).collect();
        std::fs::write(&file, &content).unwrap();
        let capped = Journal::open(
            base.join("j2"),
            base.join("s2"),
            JournalConfig {
                max_snapshot_bytes: 100,
                ..JournalConfig::default()
            },
        )
        .unwrap();
        capped.process("rm big.bin", Some(work.clone()), Author::Human);
        std::fs::remove_file(&file).unwrap();

        let records = load_records(capped.journal_dir());
        let ops = build_ops(&records, 10);
        assert!(ops[0].partial);
        let report = restore(&capped, &ops[0], Author::Human).unwrap();
        assert!(report.ok());
        assert!(report.partial);
        assert_eq!(std::fs::read(&file).unwrap(), &content[..100]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_reports_a_missing_blob() {
        let (journal, _base, work) = setup("missing-blob");
        let file = work.join("f.txt");
        let op = Op {
            id: "x".to_owned(),
            line: "rm f.txt".to_owned(),
            ts: "2026-11-07T14:02:00Z".to_owned(),
            time: "14:02".to_owned(),
            author: Author::Human,
            cwd: Some(work.display().to_string()),
            files: vec![OpFile {
                path: file.display().to_string(),
                hash: Some("00".repeat(32)),
                post_hash: None,
                redacted: false,
                mode: None,
            }],
            partial: false,
            class: OpClass::Delete,
            count: 1,
        };
        let report = restore(&journal, &op, Author::Human).unwrap();
        assert!(!report.ok());
        assert_eq!(report.failed.len(), 1);
        assert!(report.failed[0].1.contains("snapshot missing"));
    }

    #[test]
    fn mv_undo_restores_content_but_keeps_the_target() {
        let (journal, base, work) = setup("mv");
        let a = work.join("a.txt");
        let b = work.join("b.txt");
        std::fs::write(&a, b"content of a").unwrap();
        journal.process("mv a.txt b.txt", Some(work.clone()), Author::Human);
        std::fs::rename(&a, &b).unwrap();

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok(), "report: {}", report.summary());
        // The content is back at the old name…
        assert_eq!(std::fs::read(&a).unwrap(), b"content of a");
        // …and the target the mv created is deliberately left in place
        // (an undo never deletes a file as a side effect).
        assert_eq!(std::fs::read(&b).unwrap(), b"content of a");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_delete_shows_the_file_list() {
        let op = Op {
            id: "x".to_owned(),
            line: "rm f.txt".to_owned(),
            ts: "2026-11-07T14:02:00Z".to_owned(),
            time: "14:02".to_owned(),
            author: Author::Human,
            cwd: None,
            files: vec![OpFile {
                path: "/w/f.txt".to_owned(),
                hash: Some("h".to_owned()),
                post_hash: None,
                redacted: false,
                mode: None,
            }],
            partial: false,
            class: OpClass::Delete,
            count: 1,
        };
        let lines = preview(&op, Path::new("/nonexistent"));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].0, PreviewKind::File);
        assert_eq!(lines[0].1, "/w/f.txt");
    }

    #[test]
    fn preview_modify_bounded_diff() {
        let base = temp_dir("preview");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        let src = base.join("before.txt");
        // 50 lines before, 50 lines after, one line changed.
        let before: Vec<String> = (0..50).map(|i| format!("line {i}")).collect();
        let mut after = before.clone();
        after[25] = "CHANGED".to_owned();
        std::fs::write(&src, before.join("\n")).unwrap();
        let outcome = snapshots::snapshot(&snaps, &src, 1024 * 1024)
            .unwrap()
            .unwrap();

        let op = Op {
            id: "x".to_owned(),
            line: "echo x > f.txt".to_owned(),
            ts: "2026-11-07T14:02:00Z".to_owned(),
            time: "14:02".to_owned(),
            author: Author::Human,
            cwd: None,
            files: vec![OpFile {
                path: base.join("current.txt").display().to_string(),
                hash: Some(outcome.hash),
                post_hash: None,
                redacted: false,
                mode: None,
            }],
            partial: false,
            class: OpClass::Modify,
            count: 1,
        };
        std::fs::write(base.join("current.txt"), after.join("\n")).unwrap();

        let lines = preview(&op, &snaps);
        let removed: Vec<&String> = lines
            .iter()
            .filter(|(k, _)| *k == PreviewKind::Removed)
            .map(|(_, t)| t)
            .collect();
        let added: Vec<&String> = lines
            .iter()
            .filter(|(k, _)| *k == PreviewKind::Added)
            .map(|(_, t)| t)
            .collect();
        assert_eq!(removed, vec![&"line 25".to_owned()]);
        assert_eq!(added, vec![&"CHANGED".to_owned()]);
        // Bounded: far fewer lines than the 100 input lines.
        assert!(lines.len() < 20);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_caps_long_diffs() {
        let base = temp_dir("preview-cap");
        let snaps = base.join("snaps");
        std::fs::create_dir_all(&snaps).unwrap();
        let src = base.join("before.txt");
        let before: Vec<String> = (0..40).map(|i| format!("old {i}")).collect();
        let after: Vec<String> = (0..40).map(|i| format!("new {i}")).collect();
        std::fs::write(&src, before.join("\n")).unwrap();
        let outcome = snapshots::snapshot(&snaps, &src, 1024 * 1024)
            .unwrap()
            .unwrap();

        let op = Op {
            id: "x".to_owned(),
            line: "echo x > f.txt".to_owned(),
            ts: "2026-11-07T14:02:00Z".to_owned(),
            time: "14:02".to_owned(),
            author: Author::Human,
            cwd: None,
            files: vec![OpFile {
                path: base.join("current.txt").display().to_string(),
                hash: Some(outcome.hash),
                post_hash: None,
                redacted: false,
                mode: None,
            }],
            partial: false,
            class: OpClass::Modify,
            count: 1,
        };
        std::fs::write(base.join("current.txt"), after.join("\n")).unwrap();

        let lines = preview(&op, &snaps);
        let changed = lines
            .iter()
            .filter(|(k, _)| matches!(k, PreviewKind::Removed | PreviewKind::Added))
            .count();
        assert!(changed <= PREVIEW_CHANGED_LINES, "changed: {changed}");
        assert!(
            lines
                .iter()
                .any(|(k, t)| *k == PreviewKind::Note && t.contains("more changed lines")),
            "a truncation note is expected"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn load_records_tolerates_torn_lines() {
        let base = temp_dir("torn");
        let jdir = base.join("journal");
        std::fs::create_dir_all(&jdir).unwrap();
        let good = Record {
            ts: "2026-11-07T14:02:00Z".to_owned(),
            session: "s".to_owned(),
            cwd: None,
            line: "rm x".to_owned(),
            author: Author::Human,
            tracked: vec![TrackedFile {
                path: "x".to_owned(),
                hash: Some("h".to_owned()),
                post_hash: None,
                mode: None,
            }],
            partial: false,
            redacted: Vec::new(),
        };
        let good_json = serde_json::to_string(&good).unwrap();
        std::fs::write(
            jdir.join("commands.jsonl"),
            format!("{good_json}\n{{\"ts\":\"torn"),
        )
        .unwrap();
        let records = load_records(&jdir);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].line, "rm x");
        let _ = std::fs::remove_dir_all(&base);
    }

    // --- task 029: restore gate ----------------------------------------

    /// sha256 of `content`, independent of the module under test.
    fn sha(content: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(content);
        let mut out = String::with_capacity(64);
        for byte in digest.iter() {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    fn gate_base(name: &str) -> PathBuf {
        let base = temp_dir(name);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn gate_op(path: &Path, post_hash: Option<String>) -> Op {
        Op {
            id: "id".to_owned(),
            line: "echo v2 > f.txt".to_owned(),
            ts: "2026-11-07T14:02:00Z".to_owned(),
            time: "14:02".to_owned(),
            author: Author::Human,
            cwd: None,
            files: vec![OpFile {
                path: path.display().to_string(),
                hash: Some("blob".to_owned()),
                post_hash,
                redacted: false,
                mode: None,
            }],
            partial: false,
            class: OpClass::Modify,
            count: 1,
        }
    }

    /// The common case: current content matches the post-command
    /// fingerprint → silent restore, no warning.
    #[test]
    fn gate_proceeds_when_the_fingerprint_matches() {
        let base = gate_base("gate-match");
        let file = base.join("f.txt");
        std::fs::write(&file, b"v2\n").unwrap();
        let op = gate_op(&file, Some(sha(b"v2\n")));
        assert_eq!(gate(&op, true), Gate::Proceed);
        assert!(check_drift(&op).clean());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A changed file opens the warning, names the drift, and carries the
    /// card's verbatim warning line.
    #[test]
    fn gate_warns_when_the_file_changed_after_the_fingerprint() {
        let base = gate_base("gate-drift");
        let file = base.join("f.txt");
        std::fs::write(&file, b"v1.5\n").unwrap();
        let op = gate_op(&file, Some(sha(b"v2\n")));
        match gate(&op, true) {
            Gate::Warn(drift) => {
                assert_eq!(drift.drifted, vec![file.display().to_string()]);
                assert!(drift.missing.is_empty());
                assert!(!drift.clean());
                assert_eq!(
                    drift.summary(),
                    crate::i18n::ta(
                        "restore-changed-outside-basher",
                        &[("arg1", format!("{}", file.display()))]
                    )
                );
            }
            Gate::Proceed => panic!("drift must warn"),
        }
        assert_eq!(
            warning_line(&op),
            "⚠ edited outside basher since 14:02 — restoring discards those changes"
        );
        assert_eq!(
            drift_details(&check_drift(&op)),
            vec![format!("  {} — changed outside basher", file.display())]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A file deleted outside basher warns too (with its own wording).
    #[test]
    fn gate_warns_when_the_file_is_missing() {
        let base = temp_dir("gate-missing");
        let file = base.join("f.txt");
        let op = gate_op(&file, Some(sha(b"v2\n")));
        match gate(&op, true) {
            Gate::Warn(drift) => {
                assert_eq!(drift.missing, vec![file.display().to_string()]);
                assert!(drift.drifted.is_empty());
            }
            Gate::Proceed => panic!("a missing fingerprinted file must warn"),
        }
        assert_eq!(
            drift_details(&check_drift(&op)),
            vec![format!("  {} — deleted outside basher", file.display())]
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Old records (no `post_hash`) degrade to preview-only visibility:
    /// the op restores silently, no warning, and the file is listed as
    /// unverified.
    #[test]
    fn gate_degrades_without_a_fingerprint() {
        let base = gate_base("gate-none");
        let file = base.join("f.txt");
        std::fs::write(&file, b"whatever").unwrap();
        let op = gate_op(&file, None);
        let drift = check_drift(&op);
        assert_eq!(drift.unverified, vec![file.display().to_string()]);
        assert_eq!(gate(&op, true), Gate::Proceed);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Config off = the old behavior: drift is not even checked.
    #[test]
    fn gate_off_restores_the_old_behavior() {
        let base = gate_base("gate-off");
        let file = base.join("f.txt");
        std::fs::write(&file, b"v1.5\n").unwrap();
        let op = gate_op(&file, Some(sha(b"v2\n")));
        assert!(!check_drift(&op).clean(), "the drift is real");
        assert_eq!(gate(&op, false), Gate::Proceed);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Task 029: the journaled undo record carries the post-restore
    /// fingerprint, so undoing the undo is compared clean (no spurious
    /// warning) and the chain is guarded end to end.
    #[test]
    fn restore_undo_record_fingerprints_the_restored_state() {
        let (journal, base, work) = setup("undo-fingerprint");
        let file = work.join("f.txt");
        std::fs::write(&file, b"v1").unwrap();
        journal.process("echo v2 > f.txt", Some(work.clone()), Author::Human);
        std::fs::write(&file, b"v2").unwrap();
        journal.fingerprint_previous();

        let records = load_records(journal.journal_dir());
        let ops = build_ops(&records, 10);
        assert_eq!(gate(&ops[0], true), Gate::Proceed, "observed, no drift");

        let report = restore(&journal, &ops[0], Author::Human).unwrap();
        assert!(report.ok());

        let records = load_records(journal.journal_dir());
        let undo = records
            .iter()
            .find(|r| r.line == "undo: echo v2 > f.txt")
            .expect("the undo is journaled");
        assert_eq!(
            undo.tracked[0].post_hash.as_deref(),
            Some(sha(b"v1").as_str()),
            "the undo record's fingerprint is the state the restore produced"
        );

        let chain = build_ops(&records, 10);
        assert_eq!(gate(&chain[0], true), Gate::Proceed);
        let report = restore(&journal, &chain[0], Author::Human).unwrap();
        assert!(report.ok());
        assert_eq!(std::fs::read(&file).unwrap(), b"v2");
        let _ = std::fs::remove_dir_all(&base);
    }
}
