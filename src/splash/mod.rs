//! Animated splash screen (card 040): a starfield behind the Basher wordmark,
//! revealed by a diagonal-gradient wipe.
//!
//! Shown on every launch by default (`ui.splash`, DC-058) or when forced with
//! `--splash`. Skippable by any key after a short grace window.
//!
//! The reveal is a short timeline (≤ 2.8 s at 30 fps): a left-to-right wipe with
//! a bright leading edge, a diagonal theme gradient, a brightness shimmer, a
//! fading tagline, then a settle into the app's startup banner — or no settle at
//! all when nothing paints that banner next ([`Ending`], DC-057). Every layer
//! degrades: `NO_COLOR` and
//! reduced-motion render a static art, `tmux`/`screen` skip the shimmer, a
//! non-UTF-8 locale or a narrow terminal falls back to ASCII art (see
//! [`crate::brand`]), and a non-tty/`TERM=dumb`/`CI` run prints one plain line.

use std::io::IsTerminal;
use std::time::{Duration, Instant};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event, KeyEvent};
use crossterm::execute;
use crossterm::style::{Attribute, ResetColor, SetAttribute};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::style::{Color, Modifier, Style};
use ratatui::Terminal;

use crate::brand;
use crate::error::AppError;
use crate::i18n::{t, ta};
use crate::input::{self, InputAction};
use crate::terminal::liveness;
use crate::theme;

/// One item of shell type-ahead collected while the splash was up (task 107,
/// DC-092).
///
/// The splash used to hand back raw bytes, which cannot be fed to the line
/// mirror — so a line typed during the splash was never mirrored and its first
/// Enter reached bash unrouted. The structured form lets the app replay each
/// item through [`crate::input::builtins::LineWatcher`] as well as the PTY.
#[derive(Debug, Clone)]
pub enum SplashInput {
    /// A key press that would be forwarded to the shell.
    Key(KeyEvent),
    /// A bracketed paste.
    Paste(String),
}

/// How long the animated reveal plays at most (skippable earlier by any key).
const SPLASH_DURATION: Duration = Duration::from_millis(3300);
/// How long the *static* fallback (no colour / reduced motion) holds.
const STATIC_HOLD: Duration = Duration::from_millis(1400);
/// For this long after launch, key presses do not skip the splash. This guards
/// against type-ahead typed during startup (or leftover terminal events) from
/// making the splash vanish in its first frame — the "splash never shows" bug.
const SKIP_GRACE: Duration = Duration::from_millis(300);
/// Per-frame cadence (30 fps: smooth for a letter reveal, gentle on CPU).
const FRAME: Duration = Duration::from_millis(33);
/// Number of flying starfield particles behind the wordmark (reduced from the
/// old 140 so the art stays the focus).
const PARTICLES: usize = 30;
/// The wordmark reveal: the wipe ends here.
const WIPE_MS: u64 = 500;
/// The shimmer runs from the wipe's end to here.
const SHIMMER_END_MS: u64 = 1600;
/// The tagline fades in between here and [`TAGLINE_END_MS`].
const TAGLINE_START_MS: u64 = 1200;
const TAGLINE_END_MS: u64 = 2000;
/// The wordmark glides to the top-left between here and [`MOVE_END_MS`], landing
/// where the app draws the startup banner ([`brand::CHROME_TOP_ROWS`]) so the
/// handoff is seamless — the wordmark never disappears.
const MOVE_START_MS: u64 = 2500;
const MOVE_END_MS: u64 = 3300;

const ASCII_GLYPHS: &[u8] = b"*+xo=~-\\|/.#%@";

/// What the splash does with the wordmark when it ends (DC-057).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Glide the wordmark to the top-left origin the app's startup banner
    /// paints, so the handoff has no flash (DC-055).
    Settle,
    /// End on the centred wordmark. Nothing continues it — the onboarding
    /// wizard takes the screen, or the banner is off — so a glide would only be
    /// erased by the next draw.
    Stay,
}

/// A single flying particle.
#[derive(Clone, Copy)]
struct Particle {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    glyph: char,
}

/// A tiny deterministic LCG so we avoid pulling in a `rand` dependency.
#[derive(Clone, Copy)]
struct Rng(u64);

impl Rng {
    #[must_use]
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    /// A float in `0.0..1.0`.
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// What the terminal can render (decided once, from the environment).
#[derive(Clone, Copy)]
struct Capabilities {
    /// The wipe/shimmer run (not `NO_COLOR`, reduced motion, or a multiplexer).
    animated: bool,
    /// Colour is allowed (`NO_COLOR` unset).
    color: bool,
    /// Emit truecolor (`COLORTERM` says so, or is unset — the app already uses
    /// RGB throughout); otherwise quantize to the 256-colour cube.
    truecolor: bool,
    /// The Unicode block art is safe to draw.
    unicode: bool,
}

/// Path to the directory holding Basher's config (and the splash marker).
#[must_use]
fn config_dir() -> Option<std::path::PathBuf> {
    crate::config::config_dir()
}

/// Path of a marker file under the config dir.
#[must_use]
fn marker_path_named(name: &str) -> Option<std::path::PathBuf> {
    config_dir().map(|dir| dir.join(name))
}

/// Write a marker file (silently; a failed write just means the surface may
/// replay next launch, which is harmless).
fn write_marker(name: &str) {
    if let Some(dir) = config_dir() {
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join(name), "basher seen\n"); // i18n-exempt: marker-file bytes, not user copy
        }
    }
}

/// Whether the startup banner has been seen before (`BannerMode::FirstLaunch`).
#[must_use]
pub fn banner_seen() -> bool {
    marker_path_named(".seen-banner").is_some_and(|path| path.is_file())
}

/// Write the banner's marker (its own `FirstLaunch` gate).
pub fn mark_banner_seen() {
    write_marker(".seen-banner");
}

/// Whether an environment flag is set to a non-empty value.
fn env_flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// Read the terminal's capabilities from the environment (pure decision).
#[must_use]
fn capabilities() -> Capabilities {
    let color = brand::color_ok();
    let reduced = env_flag("BASHER_REDUCE_MOTION") || env_flag("NO_ANIMATIONS");
    let mux = std::env::var_os("TMUX").is_some() || std::env::var_os("STY").is_some();
    let colorterm = std::env::var("COLORTERM")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let truecolor = color
        && (colorterm.is_empty() || colorterm.contains("truecolor") || colorterm.contains("24bit"));
    Capabilities {
        animated: color && !reduced && !mux,
        color,
        truecolor,
        unicode: brand::unicode_ok(),
    }
}

/// Whether the environment allows animation (task 097, DC-084).
///
/// The splash and the animation registry share one policy: animated is
/// `colour && !reduced-motion && !multiplexer` ([`capabilities`]).
#[must_use]
pub fn animated_ok() -> bool {
    capabilities().animated
}

/// Whether the splash cannot use the alternate screen at all: stdout is not a
/// tty, the terminal is dumb, or we are in CI. The caller prints one plain line.
#[must_use]
fn plain_mode() -> bool {
    if !std::io::stdout().is_terminal() {
        return true;
    }
    let term = std::env::var("TERM").unwrap_or_default();
    if term.is_empty() || term == "dumb" {
        return true;
    }
    env_flag("CI")
}

/// Run the animated splash. Blocks until it finishes or a key is pressed
/// (after the skip grace window).
///
/// Keystrokes typed while the splash is up are **buffered and returned** so they
/// can be handed to the PTY shell that starts next: they are not eaten and they
/// cannot leak into the parent shell that launched Basher.
///
/// `ending` decides the last frame: the app's banner continues the wordmark
/// only when it will actually paint, so a run whose next screen is the wizard
/// ends on the centred art instead ([`Ending`], DC-057).
pub fn run(ending: Ending) -> Result<Vec<SplashInput>, AppError> {
    if plain_mode() {
        // No tty / dumb terminal / CI: one honest plain line, no escape codes,
        // no alternate screen.
        println!(
            "{}",
            ta(
                "splash-plain-version",
                &[
                    ("name", t("app-name")),
                    ("version", env!("CARGO_PKG_VERSION").to_string()),
                ],
            )
        );
        return Ok(Vec::new());
    }

    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(AppError::Io)?;
    execute!(stdout, EnterAlternateScreen, Hide).map_err(AppError::Io)?;

    let caps = capabilities();
    let animation_result = animation_loop(caps, ending);

    // Collect anything still queued when the animation stopped: key events join
    // the type-ahead buffer, other events are consumed and ignored.
    let mut typeahead = match &animation_result {
        Ok(items) => items.clone(),
        Err(_) => Vec::new(),
    };
    while !liveness::lost() && event::poll(Duration::ZERO).unwrap_or(false) {
        match event::read() {
            Ok(evt) => collect_event(evt, &mut typeahead),
            Err(_) => break,
        }
    }

    // Always restore the terminal, even if the animation failed partway.
    // SGR state is reset explicitly: the splash's dark theme must not become
    // the parent shell's default styling (dark-on-dark typed text).
    let _ = execute!(
        stdout,
        Show,
        ResetColor,
        SetAttribute(Attribute::Reset),
        LeaveAlternateScreen
    );
    let _ = terminal::disable_raw_mode();

    animation_result.map(|_| typeahead)
}

/// Translate a crossterm event into shell type-ahead, if it is one (task 107,
/// DC-092): the structured key/paste is kept so the app can feed the line
/// mirror as well as write the bytes.
fn collect_event(evt: Event, out: &mut Vec<SplashInput>) {
    match evt {
        Event::Key(key) => {
            if let InputAction::Raw(_) = input::from_key(key) {
                out.push(SplashInput::Key(key));
            }
        }
        Event::Paste(text) => {
            if let InputAction::Raw(_) = input::from_paste(&text) {
                out.push(SplashInput::Paste(text));
            }
        }
        // Resize / mouse events are consumed and ignored.
        _ => {}
    }
}

/// The frame-by-frame animation. Returns the shell type-ahead collected from
/// input typed while the splash was up.
fn animation_loop(caps: Capabilities, ending: Ending) -> Result<Vec<SplashInput>, AppError> {
    let backend = CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|err| AppError::Term(err.to_string()))?;

    let mut rng = Rng::new(0x9e3779b97f4a7c15);
    let mut particles = init_particles(&mut rng);

    let duration = if !caps.animated {
        STATIC_HOLD
    } else if ending == Ending::Stay {
        // No handoff to make: the timeline ends where the glide would have
        // started, instead of holding a frozen centred wordmark for 0.8 s.
        Duration::from_millis(MOVE_START_MS)
    } else {
        SPLASH_DURATION
    };
    let start = Instant::now();
    let mut typeahead: Vec<SplashInput> = Vec::new();
    let mut grace_collected = false;

    loop {
        // The terminal that drives the splash can disappear (a scripted
        // driver that exited): stop instead of spinning on a hung-up tty.
        if liveness::lost() {
            return Ok(typeahead);
        }
        let size = terminal.size().map_err(AppError::Io)?;
        let (width, height) = (size.width, size.height);
        let elapsed_ms = start.elapsed().as_millis() as u64;

        terminal
            .draw(|f| {
                f.buffer_mut().reset();
                // Paint the theme background so the splash is dark on every
                // terminal profile (light profiles would show a white screen).
                let area = f.area();
                f.buffer_mut()
                    .set_style(area, Style::default().bg(theme::bg()));
                render_frame(
                    f,
                    &mut particles,
                    &mut rng,
                    width,
                    height,
                    elapsed_ms,
                    caps,
                    ending,
                );
            })
            .map_err(AppError::Io)?;

        // Stop on timeout.
        if start.elapsed() >= duration {
            break;
        }

        // During the grace window, do not even listen: key type-ahead and
        // startup events (e.g. an early resize) must not skip the splash.
        if start.elapsed() < SKIP_GRACE {
            std::thread::sleep(FRAME);
            continue;
        }

        // Once, right when the grace window ends: everything queued *at that
        // moment* was typed during/around startup, so it is collected as
        // type-ahead and must not skip the splash.
        if !grace_collected {
            grace_collected = true;
            while !liveness::lost() && event::poll(Duration::ZERO).unwrap_or(false) {
                match event::read() {
                    Ok(evt) => collect_event(evt, &mut typeahead),
                    Err(err) => return Err(AppError::Io(err)),
                }
            }
            continue;
        }

        if liveness::lost() {
            break;
        }
        if event::poll(FRAME).map_err(AppError::Io)? {
            let evt = event::read().map_err(AppError::Io)?;

            // A deliberate key press (typed after the grace window) skips the
            // splash; its events — and everything queued behind it — still go
            // to the shell, nothing is eaten.
            let mut skip = false;
            match evt {
                Event::Key(key) => {
                    skip = true;
                    if let InputAction::Raw(_) = input::from_key(key) {
                        typeahead.push(SplashInput::Key(key));
                    }
                }
                Event::Paste(text) => {
                    if let InputAction::Raw(_) = input::from_paste(&text) {
                        typeahead.push(SplashInput::Paste(text));
                    }
                }
                _ => {}
            }
            if skip {
                break;
            }
        }
    }

    Ok(typeahead)
}

/// Create the initial set of particles at random positions and velocities.
fn init_particles(rng: &mut Rng) -> Vec<Particle> {
    (0..PARTICLES)
        .map(|_| {
            let glyph = ASCII_GLYPHS
                .get((rng.next_u64() % ASCII_GLYPHS.len() as u64) as usize)
                .copied()
                .unwrap_or(b'*') as char;
            Particle {
                x: rng.unit() * 80.0,
                y: rng.unit() * 24.0,
                vx: (rng.unit() - 0.5) * 2.0,
                vy: (rng.unit() - 0.5) * 2.0,
                glyph,
            }
        })
        .collect()
}

/// A style for an RGB color at a cell: truecolor directly, else the nearest
/// 256-colour index with a 4×4 Bayer nudge to break up banding.
fn color_style(rgb: brand::Rgb, caps: Capabilities, x: u16, y: u16) -> Style {
    if !caps.color {
        return Style::default();
    }
    let color = if caps.truecolor {
        Color::Rgb(rgb.0, rgb.1, rgb.2)
    } else {
        let dither = |channel: u8| -> u8 {
            let nudged = f64::from(channel) + (brand::bayer4(x, y) - 0.5) * 16.0;
            nudged.clamp(0.0, 255.0) as u8
        };
        Color::Indexed(brand::to_256((dither(rgb.0), dither(rgb.1), dither(rgb.2))))
    };
    Style::default().fg(color)
}

/// Scale an RGB color's brightness by `factor` (for the shimmer).
fn scale(rgb: brand::Rgb, factor: f64) -> brand::Rgb {
    let apply = |c: u8| (f64::from(c) * factor).clamp(0.0, 255.0) as u8;
    (apply(rgb.0), apply(rgb.1), apply(rgb.2))
}

/// Advance and draw one frame: the starfield, the revealing wordmark, and the
/// tagline.
fn render_frame(
    f: &mut ratatui::Frame,
    particles: &mut [Particle],
    rng: &mut Rng,
    width: u16,
    height: u16,
    elapsed_ms: u64,
    caps: Capabilities,
    ending: Ending,
) {
    let w = width.max(1) as f64;
    let h = height.max(1) as f64;

    // The move progress: 0 while centred, 1 at the grid origin where the app
    // draws the startup banner. Eased so the glide reads as a settle, not a
    // jump, and the wordmark never disappears between the two surfaces. With
    // `Ending::Stay` the art never leaves the centre (DC-057).
    let move_t = if ending == Ending::Stay || elapsed_ms < MOVE_START_MS {
        0.0
    } else {
        ((elapsed_ms - MOVE_START_MS) as f64 / (MOVE_END_MS - MOVE_START_MS) as f64).clamp(0.0, 1.0)
    };
    let eased = ease_in_out(move_t);

    // The starfield drifts behind everything, then fades out once the move is
    // half done (the handoff frame must match the app's banner, which has none).
    if move_t < 0.5 {
        let particle_style = if caps.color {
            Style::default().fg(Color::Cyan).add_modifier(Modifier::DIM)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
        for p in particles.iter_mut() {
            p.x += p.vx;
            p.y += p.vy;
            if p.x < 0.0 || p.x >= w || p.y < 0.0 || p.y >= h {
                *p = Particle {
                    x: rng.unit() * w,
                    y: rng.unit() * h,
                    vx: (rng.unit() - 0.5) * 2.0,
                    vy: (rng.unit() - 0.5) * 2.0,
                    glyph: p.glyph,
                };
            }
            let x = (p.x as u16).min(width.saturating_sub(1));
            let y = (p.y as u16).min(height.saturating_sub(1));
            f.buffer_mut()[(x, y)]
                .set_char(p.glyph)
                .set_style(particle_style);
        }
    }

    let Some(art) = brand::wordmark_for(width, caps.unicode) else {
        // Too narrow even for the compact art: a plain bold word instead.
        draw_plain(f, width, height, elapsed_ms, caps);
        return;
    };
    let art_w = brand::art_width(art);
    let art_h = art.len() as u16;
    if art_w == 0 || art_h == 0 || art_w + 2 > width || art_h + 3 > height {
        draw_plain(f, width, height, elapsed_ms, caps);
        return;
    }
    // Centre a little above the middle (room for the tagline), then glide to the
    // top-left grid origin.
    let centered_x = f64::from((width - art_w) / 2);
    let centered_y = f64::from((height.saturating_sub(art_h) / 2).saturating_sub(1));
    let home_x = 0.0_f64;
    let home_y = f64::from(brand::CHROME_TOP_ROWS);
    let art_x = (centered_x + (home_x - centered_x) * eased).round() as u16;
    let art_y = (centered_y + (home_y - centered_y) * eased).round() as u16;
    let stops = theme::gradient();

    // The wipe progress in columns (all columns once animated is off or done).
    let revealed = if caps.animated && elapsed_ms < WIPE_MS {
        (f64::from(art_w) * (elapsed_ms as f64 / WIPE_MS as f64)) as u16
    } else {
        art_w
    };

    for (row_i, row) in art.iter().enumerate() {
        for (col_i, ch) in row.chars().enumerate() {
            if ch == ' ' {
                continue;
            }
            let col = col_i as u16;
            if col > revealed {
                continue;
            }
            let x = art_x + col;
            let y = art_y + row_i as u16;
            if x >= width || y >= height {
                continue;
            }
            // The pure diagonal gradient is exactly what the app's startup
            // banner paints, so the settle frame hands off with no flash.
            let mut rgb = brand::lerp3(
                stops[0],
                stops[1],
                stops[2],
                brand::diagonal(col, row_i as u16, art_w, art_h),
            );
            // Shimmer: a travelling brightness wave along the letters (gone by
            // the handoff frame).
            if caps.animated && (WIPE_MS..SHIMMER_END_MS).contains(&elapsed_ms) {
                let phase = ((elapsed_ms - WIPE_MS) as f64 / 1200.0) * std::f64::consts::TAU;
                let wave = (phase - f64::from(col) / 6.0).sin();
                rgb = scale(rgb, 1.0 + 0.15 * wave);
            }
            // The wipe's leading edge is a bright "comet".
            if caps.animated && elapsed_ms < WIPE_MS && col + 2 >= revealed {
                rgb = brand::lerp(rgb, (255, 255, 255), 0.7);
            }
            let style = color_style(rgb, caps, x, y).add_modifier(Modifier::BOLD);
            f.buffer_mut()[(x, y)].set_char(ch).set_style(style);
        }
    }

    draw_tagline(f, width, art_y + art_h + 1, elapsed_ms, caps, eased);
}

/// A smooth S-curve (`3t² − 2t³`) easing for the settle.
fn ease_in_out(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The plain fallback: a bold `basher` (wiped in the same way) and the tagline.
fn draw_plain(
    f: &mut ratatui::Frame,
    width: u16,
    height: u16,
    elapsed_ms: u64,
    caps: Capabilities,
) {
    let word = "basher";
    let chars: Vec<char> = word.chars().collect();
    let word_w = chars.len() as u16;
    if word_w + 2 > width {
        return;
    }
    let x0 = (width - word_w) / 2;
    let y = height.saturating_div(2).saturating_sub(1);
    let accent = theme::ansi_rgb(6);
    let revealed = if caps.animated && elapsed_ms < WIPE_MS {
        (f64::from(word_w) * (elapsed_ms as f64 / WIPE_MS as f64)) as usize
    } else {
        chars.len()
    };
    for (i, ch) in chars.iter().enumerate() {
        if i > revealed {
            break;
        }
        let x = x0 + i as u16;
        if x >= width || y >= height {
            continue;
        }
        let rgb = brand::lerp(theme::fg_rgb(), accent, i as f64 / word_w.max(1) as f64);
        let style = color_style(rgb, caps, x, y).add_modifier(Modifier::BOLD);
        f.buffer_mut()[(x, y)].set_char(*ch).set_style(style);
    }
    draw_tagline(f, width, y + 2, elapsed_ms, caps, 0.0);
}

/// Draw the fading tagline under the wordmark. It fades in, then out with the
/// move (`eased` = the move progress).
fn draw_tagline(
    f: &mut ratatui::Frame,
    width: u16,
    y: u16,
    elapsed_ms: u64,
    caps: Capabilities,
    eased: f64,
) {
    if y >= f.area().height || eased >= 1.0 {
        return;
    }
    let base = if !caps.animated {
        1.0
    } else if elapsed_ms < TAGLINE_START_MS {
        0.0
    } else {
        ((elapsed_ms - TAGLINE_START_MS) as f64 / (TAGLINE_END_MS - TAGLINE_START_MS) as f64)
            .clamp(0.0, 1.0)
    };
    let alpha = base * (1.0 - eased);
    if alpha <= 0.0 {
        return;
    }
    let tagline = t("splash-tagline");
    let len = tagline.chars().count() as u16;
    if len + 2 > width {
        return;
    }
    let x0 = (width - len) / 2;
    let rgb = brand::lerp(theme::bg_rgb(), theme::fg_rgb(), alpha);
    for (i, ch) in tagline.chars().enumerate() {
        let x = x0 + i as u16;
        if x >= width {
            break;
        }
        let style = color_style(rgb, caps, x, y);
        f.buffer_mut()[(x, y)].set_char(ch).set_style(style);
    }
}
