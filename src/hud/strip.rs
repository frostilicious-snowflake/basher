//! The bottom status strip (task 016): a read-only one-row summary of
//! mode, context usage, token usage, and the shell's working directory.
//!
//! Layout: `basher  ai:OFF  ctx ▮▮▯▯▯  34%  12.4k tok  ~/dev/basher` —
//! items left-aligned, separated by two spaces. Unlike the topbar this row
//! is not clickable: no hit-testing, no actions. When the terminal is too
//! narrow, items are dropped from the middle out (cost, then the context
//! gauge, then the cwd); `basher` and the mode are always kept.
//!
//! Widths are counted in characters, not bytes: the gauge blocks (`▮`/`▯`)
//! and the em dash are multibyte.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

use crate::hud::ring;
use crate::theme;

/// The gap between strip items.
const SEP: usize = 2;

/// The strip's color thresholds (percent): amber above 70, red above 90 —
/// independent of the topbar ring's compression thresholds.
const AMBER_PERCENT: usize = 70;
const RED_PERCENT: usize = 90;

/// How loud a short-lived notice is (BR-034). The notice rides the gap row
/// above the status strip, so the colour and the glyph are read at a glance —
/// colour is never the only channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// A plain status line (`:notes`, "AI mode on — …").
    Info,
    /// Something to notice that is not a failure (e.g. "a turn is running").
    Warn,
    /// A failure or a refusal (an unknown command, a failed export).
    Error,
}

impl NoticeKind {
    /// The leading glyph: a second channel beside the colour.
    #[must_use]
    pub fn glyph(self) -> &'static str {
        match self {
            NoticeKind::Info => "i",
            NoticeKind::Warn => "!",
            NoticeKind::Error => "✗",
        }
    }

    /// The notice style: bold, coloured by kind — the theme text colour for
    /// info, amber [`theme::warn`] for a warning, the contrast-checked
    /// [`theme::alert`] for a failure (BR-034). The background is the chrome
    /// [`theme::bar_bg`] (card 169), so the notice reads as Basher's chrome
    /// and not as terminal output; it is also the background the colours are
    /// contrast-tested against.
    #[must_use]
    pub fn style(self) -> Style {
        let fg = match self {
            NoticeKind::Info => theme::fg(),
            NoticeKind::Warn => theme::warn(),
            NoticeKind::Error => theme::alert(),
        };
        Style::default().fg(fg).bg(theme::bar_bg()).bold()
    }
}

/// Everything the strip shows, in one place.
#[derive(Debug, Clone, Default)]
pub struct StripState {
    /// A turn is running or AI mode is on (the `ai:ON` state, DC-021 family).
    pub ai_active: bool,
    /// The AI context usage `(used, total)`; `None` hides the gauge.
    pub context: Option<(usize, usize)>,
    /// Total provider-reported tokens across the session; `None` (no data
    /// yet) shows the dim `$—` placeholder.
    pub used_tokens: Option<u64>,
    /// The shell's working directory, already shortened to `~/…`.
    pub cwd: Option<String>,
    /// AFK mode is on (task 025, DC-030): the dim-amber banner segment is
    /// shown after the mode item.
    pub afk: bool,
    /// AUTO is on (task 109, DC-096): the assistant runs its commands with no
    /// prompt. The loud, never-dropped banner segment is shown right after the
    /// mode.
    pub auto: bool,
    /// A turn is running: its tool-step count so far (task 086, DC-073). The
    /// segment is the live affordance that the assistant is still working and
    /// how to stop it — visible even while a modal covers the transcript.
    pub turn_steps: Option<usize>,
    /// A step of the running turn is in flight (task 105): the turn's
    /// current spinner frame, so the segment agrees with the animated
    /// transcript head. `None` (no step running) keeps the segment static.
    pub turn_step_frame: Option<&'static str>,
    /// A Basher state note (task 108, DC-093): what is possible *right now* —
    /// `app owns the screen · no scrollback`, `Shift+wheel to scroll`,
    /// `approval waits for the program to exit`, or the flood's
    /// `↓ N new lines`. `None` when there is nothing to explain.
    pub note: Option<String>,
    /// Assistant lines waiting in the human lane's queue (task 110, DC-095).
    /// While a turn runs the count rides in the turn segment
    /// (`working… · 1 queued`); at the prompt it is its own segment.
    pub queued: usize,
    /// A shell command the *user* typed in the human lane is running (task
    /// 110, DC-095): the turn segment then reads
    /// `waiting for your command…`, because the agent's next `run_command`
    /// waits for it (the step lease).
    pub human_busy: bool,
    /// An approval prompt is up and answerable (task 110, DC-095): the strip
    /// says so next to the lane, so `y/n` can never be confused with lane
    /// text. A *deferred* gate is the state note's case instead.
    pub approval_pending: bool,
}

/// The AFK banner label (task 025): what auto-runs and what still asks.
pub fn afk_banner() -> String {
    crate::i18n::t("strip-afk-read-only-auto-run-writes-need")
}

/// The AUTO banner label (task 109, DC-096): the assistant is running its
/// commands with no prompt at all, and this is the way out. Never dropped by
/// the width rules — the mode must be impossible to miss.
pub fn auto_banner() -> String {
    crate::i18n::t("strip-auto-runs-without-asking-go-off")
}

/// Over a full-screen app the alternate screen has no history, so the wheel
/// scrolls nothing (task 108, DC-093): naming that beats silently ignoring the
/// gesture.
pub fn app_no_scrollback() -> String {
    crate::i18n::t("strip-app-owns-the-screen-no-scrollback")
}

/// Over a mouse-tracking app the wheel belongs to the app (DC-022): the one
/// gesture the app never receives is the escape, and the strip names it.
pub fn shift_wheel() -> String {
    crate::i18n::t("strip-shift-wheel-to-scroll")
}

/// A gate cannot be answered while a program or an app owns the tty
/// (task 108, DC-093): the prompt waits for the shell to come back.
pub fn approval_waits() -> String {
    crate::i18n::t("strip-approval-waits-for-the-program-to-exit")
}

/// An approval is up and answerable (task 110, DC-095): the keys that answer
/// it, spelled out next to the human lane — whose `Enter` submits the lane and
/// never resolves the gate.
pub fn approval_waiting() -> String {
    crate::i18n::t("strip-approval-waiting-y-n")
}

/// The flood affordance: how many lines arrived below a scrolled-back
/// viewport. Thousands are grouped with a space (`↓ 1 234 new lines`), the way
/// the card reads.
#[must_use]
pub fn new_lines_note(count: usize) -> String {
    crate::i18n::ta(
        "strip-new-line",
        &[
            ("arg1", format!("{}", group_thousands(count))),
            ("arg2", format!("{}", if count == 1 { "" } else { "s" })),
        ],
    )
}

/// `1234` → `1 234`. Local and tiny: the strip's other number format
/// ([`format_tokens`]) rounds, and this one must not.
fn group_thousands(n: usize) -> String {
    let digits = n.to_string();
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && (bytes.len() - index) % 3 == 0 {
            out.push(' ');
        }
        out.push(char::from(*byte));
    }
    out
}

/// The strip's state note for the current state (task 108, DC-093), in
/// priority order: a deferred gate explains why the prompt is unanswerable,
/// then what the viewport can do over an app, then the lines that arrived
/// below a scrolled-back viewport. Pure, so the priority is a unit test.
#[must_use]
pub fn state_note(
    approval_deferred: bool,
    app_owns_screen: bool,
    mouse_tracking: bool,
    new_lines_below: usize,
) -> Option<String> {
    if approval_deferred {
        return Some(approval_waits());
    }
    if app_owns_screen {
        return Some(
            if mouse_tracking {
                shift_wheel()
            } else {
                app_no_scrollback()
            }
            .to_owned(),
        );
    }
    if new_lines_below > 0 {
        return Some(new_lines_note(new_lines_below));
    }
    None
}

/// One painted strip cell: a label at columns `[start, end)` (characters)
/// and its style.
#[derive(Debug, Clone)]
pub struct StripItem {
    pub label: String,
    pub style: Style,
    pub start: u16,
    pub end: u16,
}

/// Compact human form of a token count: `999`, `12.4k`, `1.2M`.
#[must_use]
pub fn format_tokens(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    }
}

/// Shorten `path` against `home`: `~` for the home directory itself, `~/…`
/// for anything under it, the path as-is otherwise (or when `home` is
/// unknown).
#[must_use]
pub fn shorten_path(path: &std::path::Path, home: Option<&std::path::Path>) -> String {
    let text = path.to_string_lossy();
    match home {
        Some(h) if !h.as_os_str().is_empty() => {
            let home_text = h.to_string_lossy();
            if home_text == *text {
                "~".to_owned()
            } else if let Some(rest) = text.strip_prefix(home_text.as_ref()) {
                if rest.is_empty() {
                    "~".to_owned()
                } else {
                    format!("~{rest}")
                }
            } else {
                text.into_owned()
            }
        }
        _ => text.into_owned(),
    }
}

/// The gauge's strip color by percent: green ≤ 70, amber 71–90, red > 90.
#[must_use]
pub fn ctx_color(percent: usize) -> Color {
    if percent > RED_PERCENT {
        theme::ansi(1) // red
    } else if percent > AMBER_PERCENT {
        theme::ansi(3) // amber
    } else {
        theme::ansi(2) // green
    }
}

/// The strip items in display order, with zeroed column ranges.
fn items(state: &StripState) -> Vec<StripItem> {
    let dim = |fg: Color| {
        Style::default()
            .fg(fg)
            .bg(theme::bar_bg())
            .add_modifier(Modifier::DIM)
    };

    let mode = if state.ai_active {
        StripItem {
            label: crate::i18n::t("strip-ai-on").to_owned(),
            // The dim-red active family (DC-021).
            style: dim(theme::ansi(1)),
            start: 0,
            end: 0,
        }
    } else {
        StripItem {
            label: crate::i18n::t("strip-ai-off").to_owned(),
            style: dim(theme::ansi(8)),
            start: 0,
            end: 0,
        }
    };

    let mut out = vec![
        StripItem {
            label: "basher".to_owned(),
            style: Style::default().fg(theme::fg()).bg(theme::bar_bg()).bold(),
            start: 0,
            end: 0,
        },
        mode,
    ];

    // The AUTO banner (task 109, DC-096): the loudest segment in the strip —
    // dim-red, right after the mode, and never dropped by the width rules.
    // While it is up, every command the assistant asks for runs with no
    // prompt, so it must be impossible to miss and impossible to forget.
    if state.auto {
        out.push(StripItem {
            label: auto_banner(),
            style: dim(theme::ansi(1)),
            start: 0,
            end: 0,
        });
    }

    // The live turn (task 086, DC-073): the assistant is still working, and
    // this is where the user finds out how to stop it. It rides right after
    // the mode — the transcript may be covered by a modal, the strip is not.
    // The lane (task 110, DC-095) adds two facts to the same segment: a
    // command the user typed is running (`waiting for your command…`, the
    // step lease) and how many prompts are queued behind the turn.
    if let Some(steps) = state.turn_steps {
        // A running step (task 105): the same spinner frame the head
        // animates, so the bottom line and the head agree; without one the
        // segment keeps its static text.
        let verb = if state.human_busy {
            crate::i18n::t("strip-waiting-for-your-command")
        } else {
            crate::i18n::t("strip-working")
        };
        let spinner = match state.turn_step_frame {
            Some(frame) if steps > 0 => format!("{frame} "),
            _ => String::new(),
        };
        let step_part = if steps > 0 {
            crate::i18n::ta("strip-steps-steps", &[("steps", format!("{steps}"))])
        } else {
            String::new()
        };
        let queue_part = if state.queued > 0 {
            crate::i18n::ta("strip-queued", &[("arg1", format!("{}", state.queued))])
        } else {
            String::new()
        };
        out.push(StripItem {
            label: crate::i18n::ta(
                "strip-assistant-spinner-verb-step-part-queue-part",
                &[
                    ("spinner", format!("{spinner}")),
                    ("verb", format!("{verb}")),
                    ("step_part", format!("{step_part}")),
                    ("queue_part", format!("{queue_part}")),
                ],
            ),
            style: dim(theme::ansi(6)),
            start: 0,
            end: 0,
        });
    } else if state.queued > 0 {
        // No turn running and prompts still waiting (task 110, DC-095): a
        // stop, a denial or an error kept them. The head carries the offer
        // (`Enter runs the next, Esc drops`); the strip carries the count.
        out.push(StripItem {
            label: crate::i18n::ta("strip-queued-2", &[("arg1", format!("{}", state.queued))]),
            style: dim(theme::ansi(6)),
            start: 0,
            end: 0,
        });
    }

    // An answerable approval (task 110, DC-095): the lane is typeable next to
    // it, so the strip names the keys that *do* answer the gate — `Enter`
    // submits the lane and never resolves it.
    if state.approval_pending {
        out.push(StripItem {
            label: approval_waiting(),
            style: dim(theme::ansi(1)),
            start: 0,
            end: 0,
        });
    }

    // The AFK banner (task 025, DC-030): dim-amber, right after the mode —
    // it tells what auto-runs and what still asks while AFK is on.
    if state.afk {
        out.push(StripItem {
            label: afk_banner(),
            style: dim(theme::ansi(3)),
            start: 0,
            end: 0,
        });
    }

    if let Some((used, total)) = state.context {
        out.push(StripItem {
            label: format!("ctx {}", ring::gauge(used, total)),
            style: Style::default()
                .fg(ctx_color(ring::percent(used, total)))
                .bg(theme::bar_bg()),
            start: 0,
            end: 0,
        });
    }

    // Cost slot: a real (token) count when the provider reported usage,
    // otherwise a dim placeholder — Basher has no price table, so it never
    // invents dollars.
    out.push(match state.used_tokens {
        Some(n) => StripItem {
            label: crate::i18n::ta("strip-tok", &[("arg1", format!("{}", format_tokens(n)))]),
            style: Style::default().fg(theme::fg()).bg(theme::bar_bg()),
            start: 0,
            end: 0,
        },
        None => StripItem {
            label: "$—".to_owned(),
            style: dim(theme::ansi(8)),
            start: 0,
            end: 0,
        },
    });

    if let Some(cwd) = &state.cwd {
        out.push(StripItem {
            label: cwd.clone(),
            style: Style::default().fg(theme::fg()).bg(theme::bar_bg()),
            start: 0,
            end: 0,
        });
    }

    // The state note (task 108, DC-093): the one line that explains what the
    // viewport can do right now — a full-screen app's missing scrollback, the
    // `Shift+wheel` escape, a gate waiting for a program to exit, or the
    // lines that arrived below a scrolled-back viewport. Amber-dim, so it
    // reads as an explanation and never as the cwd.
    if let Some(note) = &state.note {
        out.push(StripItem {
            label: note.clone(),
            style: dim(theme::ansi(3)),
            start: 0,
            end: 0,
        });
    }

    out
}

/// The display character width of an item.
fn item_width(item: &StripItem) -> u16 {
    item.label.chars().count() as u16
}

/// The total character width of items joined by two-space separators.
fn total_width(items: &[StripItem]) -> u16 {
    let text: u16 = items.iter().map(item_width).sum();
    let seps = items.len().saturating_sub(1) as u16 * SEP as u16;
    text.saturating_add(seps)
}

/// The drop rank of an item: lower survives longer. `basher` and the mode
/// are never dropped; cost drops first, then the AFK banner, then the
/// context gauge, then the cwd.
fn drop_rank(item: &StripItem) -> Option<u8> {
    if item.label == "basher" || item.label.starts_with("ai:") {
        None
    } else if item.label == auto_banner() {
        // AUTO is never dropped (task 109, DC-096): it is the one segment
        // whose absence could make an unattended session look supervised.
        None
    } else if item.label == "$—" || item.label.ends_with(" tok") {
        Some(1) // cost drops first
    } else if item.label == afk_banner() {
        Some(2) // then the AFK banner
    } else if item.label.starts_with("ctx ") {
        Some(3) // then the context gauge
    } else if item.label.starts_with("assistant:") {
        // The live turn segment (task 086) is the affordance for stopping:
        // it drops after the cwd.
        Some(5)
    } else if item.label.ends_with(" queued") {
        // The queue count at the prompt (task 110, DC-095) is the same kind
        // of affordance: the user's own waiting text, and how to reach it.
        Some(5)
    } else if item.label.starts_with('↓')
        || item.label == app_no_scrollback()
        || item.label == shift_wheel()
        || item.label == approval_waits()
        || item.label == approval_waiting()
    {
        // The state note (task 108, DC-093) is the explanation of what is
        // possible: it survives every droppable item, and only the always-kept
        // pair outlives it.
        Some(6)
    } else {
        Some(4) // then the cwd
    }
}

/// The strip layout for a row of `width` characters: items left-aligned in
/// display order, with column ranges filled in. When the row is too narrow,
/// droppable items are removed (cost → context gauge → cwd) until it fits;
/// `basher` and the mode survive every width.
#[must_use]
pub fn segments(width: usize, state: &StripState) -> Vec<StripItem> {
    let mut items = items(state);
    let width = width as u16;

    while total_width(&items) > width {
        // Drop the highest-ranked item; on ties, the later item in display
        // order.
        let mut best: Option<(usize, u8)> = None;
        for (index, item) in items.iter().enumerate() {
            if let Some(rank) = drop_rank(item) {
                if best.map(|(_, r)| rank < r).unwrap_or(true) {
                    best = Some((index, rank));
                }
            }
        }
        let Some((index, _)) = best else {
            break; // Only the always-kept items remain.
        };
        items.remove(index);
    }

    let mut col = 0u16;
    for item in &mut items {
        item.start = col;
        item.end = col + item_width(item);
        col = item.end.saturating_add(SEP as u16);
    }
    items
}

/// Draw the strip into `area`: a uniform background edge-to-edge, then the
/// items left-aligned. The row is read-only — no hover, no hit-testing.
pub fn draw(f: &mut ratatui::Frame, area: Rect, state: &StripState) {
    if area.height == 0 {
        return;
    }
    f.buffer_mut()
        .set_style(area, Style::default().bg(theme::bar_bg()));
    for item in segments(area.width as usize, state) {
        f.buffer_mut().set_stringn(
            area.x.saturating_add(item.start),
            area.y,
            &item.label,
            item.label.len(), // byte length: ratatui clips by bytes
            item.style,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> StripState {
        StripState {
            ai_active: false,
            context: Some((34_000, 100_000)),
            used_tokens: Some(12_400),
            cwd: Some("~/dev/basher".to_owned()),
            afk: false,
            auto: false,
            turn_steps: None,
            turn_step_frame: None,
            note: None,
            queued: 0,
            human_busy: false,
            approval_pending: false,
        }
    }

    #[test]
    fn notice_kinds_pick_their_colour_on_the_chrome_background() {
        for kind in [NoticeKind::Info, NoticeKind::Warn, NoticeKind::Error] {
            let style = kind.style();
            assert_eq!(style.bg, Some(theme::bar_bg()), "the notice row is chrome");
            assert_ne!(style.bg, Some(theme::bg()), "never the grid background");
        }
    }

    fn label<'a>(segs: &'a [StripItem], needle: &str) -> Option<&'a StripItem> {
        segs.iter().find(|s| s.label.contains(needle))
    }

    #[test]
    fn format_tokens_compacts() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(1_000), "1.0k");
        assert_eq!(format_tokens(1_240), "1.2k");
        assert_eq!(format_tokens(999_499), "999.5k");
        assert_eq!(format_tokens(1_200_000), "1.2M");
        assert_eq!(format_tokens(150_000_000), "150.0M");
    }

    #[test]
    fn shorten_path_prefixes_home() {
        let home = std::path::Path::new("/home/user");
        assert_eq!(
            shorten_path(std::path::Path::new("/home/user"), Some(home)),
            "~"
        );
        assert_eq!(
            shorten_path(
                std::path::Path::new("/home/user/dev/basher"),
                Some(home)
            ),
            "~/dev/basher"
        );
        // Outside the home: unchanged.
        assert_eq!(
            shorten_path(std::path::Path::new("/etc"), Some(home)),
            "/etc"
        );
        // No home known: unchanged.
        assert_eq!(shorten_path(std::path::Path::new("/etc"), None), "/etc");
    }

    #[test]
    fn ctx_color_thresholds() {
        assert_eq!(ctx_color(0), theme::ansi(2));
        assert_eq!(ctx_color(70), theme::ansi(2));
        assert_eq!(ctx_color(71), theme::ansi(3));
        assert_eq!(ctx_color(90), theme::ansi(3));
        assert_eq!(ctx_color(91), theme::ansi(1));
        assert_eq!(ctx_color(100), theme::ansi(1));
    }

    #[test]
    fn full_row_keeps_all_items_in_order() {
        let segs = segments(80, &state());
        let labels: Vec<&str> = segs.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "basher",
                &crate::i18n::t("strip-ai-off"),
                "ctx ▮▮▯▯▯   34%",
                "12.4k tok",
                "~/dev/basher"
            ]
        );
        assert_eq!(segs[0].start, 0);
        // Consecutive items are separated by exactly two columns.
        for pair in segs.windows(2) {
            assert_eq!(pair[1].start, pair[0].end + 2, "{labels:?}");
        }
    }

    #[test]
    fn afk_banner_shows_only_when_afk_is_on() {
        // AFK off: no banner segment at all.
        let segs = segments(100, &state());
        assert!(label(&segs, "AFK").is_none(), "{segs:?}");
        // AFK on: the banner sits right after the mode item, dim-amber.
        // (100 columns: the row with the banner is 96 characters wide.)
        let segs = segments(
            100,
            &StripState {
                afk: true,
                ..state()
            },
        );
        let labels: Vec<&str> = segs.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "basher",
                "ai:OFF",
                &afk_banner(),
                "ctx ▮▮▯▯▯   34%",
                "12.4k tok",
                "~/dev/basher"
            ]
        );
        let banner = label(&segs, "AFK").expect("banner present");
        assert_eq!(banner.style.fg, Some(theme::ansi(3)));
        assert!(banner.style.add_modifier.contains(Modifier::DIM));
    }

    /// Task 109 (DC-096), requirement 4: the AUTO segment appears only while
    /// AUTO is on, sits right after the mode, and is warning-coloured.
    #[test]
    fn auto_banner_shows_only_when_auto_is_on() {
        // AUTO off: no AUTO segment at all.
        assert!(label(&segments(120, &state()), "AUTO").is_none());

        let segs = segments(
            120,
            &StripState {
                auto: true,
                ..state()
            },
        );
        let labels: Vec<&str> = segs.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels[0], "basher");
        assert_eq!(labels[1], "ai:OFF");
        assert_eq!(labels[2], auto_banner(), "AUTO rides right after the mode");
        let banner = label(&segs, "AUTO").expect("banner present");
        assert_eq!(banner.style.fg, Some(theme::ansi(1)));
        assert!(banner.style.add_modifier.contains(Modifier::DIM));
    }

    /// The AUTO banner is never dropped: at a width where every other
    /// droppable item is gone, it is still on the row (requirement 4 —
    /// impossible to miss).
    #[test]
    fn auto_banner_survives_every_width() {
        let st = StripState {
            auto: true,
            ..state()
        };
        let has = |w: usize, needle: &str| label(&segments(w, &st), needle).is_some();
        // The row with the AUTO banner is wider than the plain one.
        let full = total_width(&items(&st)) as usize;
        assert!(has(full, "AUTO"));
        // Below the full width, everything droppable goes — the banner stays.
        assert!(has(full - 12, "AUTO") && !has(full - 12, " tok"));
        assert!(has(40, "AUTO"), "{:?}", segments(40, &st));
        assert!(has(20, "AUTO"), "{:?}", segments(20, &st));
    }

    #[test]
    fn afk_banner_drops_after_cost_before_the_gauge() {
        // The full row is 98 characters (the banner is 40); the drop order
        // is cost (rank 1) → AFK banner (2) → context gauge (3) → cwd (4).
        let st = StripState {
            afk: true,
            ..state()
        };
        let at = |w: usize| segments(w, &st);
        let has = |segs: &[StripItem], needle: &str| label(segs, needle).is_some();
        // Everything fits.
        assert!(has(&at(98), "AFK") && has(&at(98), " tok") && has(&at(98), "ctx "));
        // Cost (9) goes first: the banner survives it (fits down to 87).
        assert!(!has(&at(87), " tok"));
        assert!(has(&at(87), "AFK"), "{:?}", at(87));
        // Then the banner (40): the gauge survives it (down to 45).
        assert!(!has(&at(45), "AFK"));
        assert!(has(&at(45), "ctx "), "{:?}", at(45));
        // Then the gauge (15): the cwd survives it (down to 28).
        assert!(!has(&at(28), "ctx "));
        assert!(has(&at(28), "~/dev/basher"), "{:?}", at(28));
        // And only then the cwd (12): the row is bare at 14.
        assert!(!has(&at(14), "~/dev/basher"));
    }

    #[test]
    fn ai_on_is_dim_red_like_dc021() {
        let segs = segments(
            80,
            &StripState {
                ai_active: true,
                ..state()
            },
        );
        let mode = label(&segs, "ai:").expect("mode present");
        assert_eq!(mode.label, crate::i18n::t("strip-ai-on"));
        assert_eq!(mode.style.fg, Some(theme::ansi(1)));
        assert!(mode.style.add_modifier.contains(Modifier::DIM));
        let off_segs = segments(80, &state());
        let off = label(&off_segs, "ai:").expect("mode present");
        assert_eq!(off.style.fg, Some(theme::ansi(8)));
    }

    #[test]
    fn missing_cost_shows_a_dim_placeholder() {
        let segs = segments(
            80,
            &StripState {
                used_tokens: None,
                ..state()
            },
        );
        let cost = label(&segs, "$—").expect("placeholder present");
        assert_eq!(cost.style.fg, Some(theme::ansi(8)));
        assert!(cost.style.add_modifier.contains(Modifier::DIM));
    }

    #[test]
    fn truncation_drops_cost_then_ctx_then_cwd() {
        // The full row is 56 chars, so 80 cols keeps everything.
        assert!(label(&segments(80, &state()), "tok").is_some());
        assert!(label(&segments(80, &state()), "ctx ").is_some());
        assert!(label(&segments(80, &state()), "basher").is_some());

        // 50 cols: the cost drops first; the gauge and cwd survive.
        let at_50 = segments(50, &state());
        assert!(label(&at_50, "tok").is_none(), "{at_50:?}");
        assert!(label(&at_50, "ctx ").is_some());
        assert!(label(&at_50, "~/dev/basher").is_some());

        // 40 cols: the gauge drops next; only basher + mode + cwd remain.
        let at_40 = segments(40, &state());
        assert!(label(&at_40, "ctx ").is_none(), "{at_40:?}");
        assert!(label(&at_40, "basher").is_some());
        assert!(label(&at_40, "ai:").is_some());
        assert!(label(&at_40, "~/dev/basher").is_some());

        // 10 cols: even the cwd goes; the two anchor items survive.
        let at_10 = segments(10, &state());
        let labels: Vec<&str> = at_10.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, vec!["basher", "ai:OFF"]);
    }

    #[test]
    fn truncation_matrix_at_40_60_80() {
        for width in [40usize, 60, 80] {
            let segs = segments(width, &state());
            // The anchors are always first, in order.
            assert!(segs.first().map(|s| s.label.as_str()) == Some("basher"));
            assert!(segs.iter().any(|s| s.label.starts_with("ai:")));
            // Nothing overflows the row.
            assert!(
                segs.last().map(|s| s.end).unwrap_or(0) <= width as u16,
                "width {width}: {segs:?}"
            );
            // Columns are contiguous with two-space gaps.
            for pair in segs.windows(2) {
                assert_eq!(pair[1].start, pair[0].end + 2, "width {width}");
            }
        }
    }

    #[test]
    fn missing_context_hides_the_gauge() {
        let segs = segments(
            80,
            &StripState {
                context: None,
                ..state()
            },
        );
        assert!(label(&segs, "ctx ").is_none());
    }

    /// The strip's percentage is `used / total` from the same `(used, total)`
    /// the app keeps in `context_usage` — no independent estimate.
    #[test]
    fn the_gauge_shows_used_over_total_percent() {
        let segs = segments(
            80,
            &StripState {
                context: Some((32_000, 128_000)),
                ..state()
            },
        );
        let ctx = label(&segs, "ctx ").expect("gauge present");
        assert_eq!(ctx.label, "ctx ▮▯▯▯▯   25%");
        // A half-full context is 50% and three blocks.
        let segs = segments(
            80,
            &StripState {
                context: Some((64_000, 128_000)),
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "ctx ").expect("gauge present").label,
            "ctx ▮▮▮▯▯   50%"
        );
    }

    /// An unset context size (0) never renders a ring: the app's
    /// `context_usage` is `None` in that case, and the strip hides the gauge
    /// while keeping the tokens/cwd/mode.
    #[test]
    fn an_unset_context_keeps_the_strip_without_a_gauge() {
        let segs = segments(
            80,
            &StripState {
                context: None,
                ..state()
            },
        );
        let labels: Vec<&str> = segs.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["basher", "ai:OFF", "12.4k tok", "~/dev/basher"]
        );
    }

    #[test]
    fn zero_width_does_not_panic_or_overflow() {
        let segs = segments(0, &state());
        for seg in &segs {
            assert!(seg.start <= seg.end);
        }
    }

    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn draw_paints_the_row_background_and_items() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| draw(f, Rect::new(0, 23, 80, 1), &state()))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        // The whole row carries the strip background.
        for x in 0..80u16 {
            let cell = buffer.cell((x, 23)).expect("cell in bounds");
            assert_eq!(cell.bg, theme::bar_bg(), "cell {x}");
        }
        // The first column shows the `basher` label.
        assert_eq!(buffer.cell((0, 23)).expect("cell").symbol(), "b");
    }

    #[test]
    fn draw_at_zero_height_is_a_noop() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| draw(f, Rect::new(0, 0, 80, 0), &state()))
            .expect("draw");
    }

    /// Task 086 (DC-073): a running turn shows its live status and the stop
    /// affordance — the transcript may be covered by a modal, the strip is not.
    #[test]
    fn a_running_turn_shows_its_status_and_the_stop_key() {
        let segs = segments(
            120,
            &StripState {
                turn_steps: Some(0),
                ..state()
            },
        );
        let item = label(&segs, "assistant:").expect("turn segment present");
        assert_eq!(item.label, "assistant: working… · Esc stops");
        // With tool steps, they are counted.
        let segs = segments(
            120,
            &StripState {
                turn_steps: Some(3),
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "assistant:").expect("turn segment").label,
            "assistant: working… · 3 steps · Esc stops"
        );
        // No turn, no segment.
        assert!(label(&segments(120, &state()), "assistant:").is_none());
    }

    /// Task 105: while a step of the turn is in flight, the segment carries
    /// the turn's spinner frame, so the bottom line and the animated head
    /// agree; without a running step the segment stays static.
    #[test]
    fn a_running_step_shows_the_spinner_frame_in_the_turn_segment() {
        let segs = segments(
            120,
            &StripState {
                turn_steps: Some(2),
                turn_step_frame: Some("⠙"),
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "assistant:").expect("turn segment").label,
            "assistant: ⠙ working… · 2 steps · Esc stops"
        );
        // No running step: no frame in the label.
        let segs = segments(
            120,
            &StripState {
                turn_steps: Some(2),
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "assistant:").expect("turn segment").label,
            "assistant: working… · 2 steps · Esc stops"
        );
    }

    /// Task 110 (DC-095): the lane's facts in the strip — the queue count
    /// rides in the turn segment, a human command turns the verb into
    /// `waiting for your command…` (the step lease), a queue with no turn is
    /// its own segment, and an answerable approval names the keys that answer
    /// it. With the lane untouched, every label is exactly what it was.
    #[test]
    fn the_lane_shows_its_queue_and_its_wait_in_the_strip() {
        // The queue rides in the turn segment (the card's `working… · 1 queued`).
        let segs = segments(
            140,
            &StripState {
                turn_steps: Some(0),
                queued: 2,
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "assistant:").expect("turn segment").label,
            "assistant: working… · 2 queued · Esc stops"
        );
        // A human command's lease: the agent is waiting for it.
        let segs = segments(
            140,
            &StripState {
                turn_steps: Some(2),
                human_busy: true,
                queued: 1,
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "assistant:").expect("turn segment").label,
            "assistant: waiting for your command… · 2 steps · 1 queued · Esc stops"
        );
        // No turn, a queue kept back by a stop: its own segment.
        let segs = segments(
            140,
            &StripState {
                queued: 3,
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "queued").expect("queue segment").label,
            "3 queued"
        );
        assert!(label(&segs, "assistant:").is_none());
        // An answerable approval names its keys next to the lane.
        let segs = segments(
            140,
            &StripState {
                turn_steps: Some(0),
                approval_pending: true,
                ..state()
            },
        );
        assert_eq!(
            label(&segs, "approval waiting")
                .expect("gate segment")
                .label,
            approval_waiting()
        );
        // Untouched: byte-identical to the pre-lane strip.
        let segs = segments(140, &state());
        assert!(label(&segs, "queued").is_none());
        assert!(label(&segs, "approval waiting").is_none());
        assert!(label(&segs, &crate::i18n::t("strip-waiting-for-your-command")).is_none());
    }

    /// The turn segment survives the drops that cost, the AFK banner, the gauge
    /// and the cwd do not: it is the only affordance for stopping the turn.
    #[test]
    fn the_turn_segment_drops_last() {
        let st = StripState {
            turn_steps: Some(1),
            ..state()
        };
        let has = |w: usize, needle: &str| label(&segments(w, &st), needle).is_some();
        let full = total_width(&items(&st)) as usize;
        // The narrowest width each item survives at: the turn segment has to
        // survive where everything else is already gone (only `basher` and the
        // mode never drop).
        let narrowest = |needle: &str| {
            (0..=full)
                .find(|w| has(*w, needle))
                .unwrap_or_else(|| panic!("{needle} never fits"))
        };
        let turn = narrowest("assistant:");
        assert!(turn < narrowest("~/dev/basher"), "cwd {turn}");
        assert!(turn < narrowest("ctx "), "context");
        assert!(turn < narrowest(" tok"), "cost");
        // And the segment is there at the full width.
        assert!(has(full, "assistant:"));
    }

    /// Task 108 (DC-093): the flood note groups thousands with a space and
    /// keeps the singular/plural honest.
    #[test]
    fn the_new_lines_note_groups_thousands() {
        assert_eq!(new_lines_note(1), "↓ 1 new line");
        assert_eq!(new_lines_note(2), "↓ 2 new lines");
        assert_eq!(new_lines_note(999), "↓ 999 new lines");
        assert_eq!(new_lines_note(1_000), "↓ 1 000 new lines");
        assert_eq!(new_lines_note(1_234), "↓ 1 234 new lines");
        assert_eq!(new_lines_note(1_234_567), "↓ 1 234 567 new lines");
    }

    /// Task 108 (DC-093): the note priority — a deferred gate first, then what
    /// the app leaves possible, then the flood.
    #[test]
    fn the_state_note_prioritises_the_gate_then_the_app_then_the_flood() {
        // Nothing to explain.
        assert_eq!(state_note(false, false, false, 0), None);
        // A scrolled-back viewport with new output below it.
        assert_eq!(
            state_note(false, false, false, 42).as_deref(),
            Some("↓ 42 new lines")
        );
        // Over an app: no scrollback without mouse tracking, the escape with
        // it (DC-022).
        assert_eq!(
            state_note(false, true, false, 0).as_deref(),
            Some(app_no_scrollback().as_str())
        );
        assert_eq!(
            state_note(false, true, true, 0).as_deref(),
            Some(shift_wheel().as_str())
        );
        // A deferred gate outranks both.
        assert_eq!(
            state_note(true, true, true, 7).as_deref(),
            Some(approval_waits().as_str())
        );
    }

    /// Task 108 (DC-093): the note survives every droppable item.
    #[test]
    fn the_state_note_drops_after_the_cwd_and_the_turn_segment() {
        let st = StripState {
            note: Some(approval_waits()),
            ..state()
        };
        let has = |w: usize, needle: &str| label(&segments(w, &st), needle).is_some();
        let full = total_width(&items(&st)) as usize;
        let narrowest = |needle: &str| {
            (0..=full)
                .find(|w| has(*w, needle))
                .unwrap_or_else(|| panic!("{needle} never fits"))
        };
        assert!(narrowest(&approval_waits()) < narrowest("~/dev/basher"));
        assert!(narrowest(&approval_waits()) < narrowest("ctx "));
        assert!(has(full, &approval_waits()));
    }
}
