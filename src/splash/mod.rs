//! Animated splash screen: flying ASCII particles + the word `basher` typed on.
//!
//! Shown on first launch (no marker file) or when forced with `--splash`. Skippable
//! by any key after a short grace window. The marker file `~/.config/basher/.seen-splash`
//! is written only when the splash actually ran, so a botched launch retries it.

use std::time::{Duration, Instant};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::style::{Attribute, ResetColor, SetAttribute};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::style::{Color, Style};
use ratatui::Terminal;

use crate::error::AppError;
use crate::input::{self, InputAction};
use crate::terminal::liveness;
use crate::theme;

/// How long the splash plays at most (skippable earlier by any key).
const SPLASH_DURATION: Duration = Duration::from_millis(3500);
/// For this long after launch, key presses do not skip the splash. This guards
/// against type-ahead typed during startup (or leftover terminal events) from
/// making the splash vanish in its first frame — the "splash never shows" bug.
const SKIP_GRACE: Duration = Duration::from_millis(300);
/// Per-frame cadence.
const FRAME: Duration = Duration::from_millis(16);
/// Number of flying particles.
const PARTICLES: usize = 140;
/// The word typed on, one character per this many frames.
const TYPE_EVERY_FRAMES: u64 = 5;
const WORD: &str = "basher";

const ASCII_GLYPHS: &[u8] = b"*+xo=~-\\|/\\#%@";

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

/// Path to the directory holding Basher's config (and the splash marker).
#[must_use]
fn config_dir() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|dir| dir.join("basher"))
}

/// Path of the splash-seen marker file.
#[must_use]
fn marker_path() -> Option<std::path::PathBuf> {
    config_dir().map(|dir| dir.join(".seen-splash"))
}

/// Whether the splash has been seen before (marker file exists).
#[must_use]
pub fn has_been_seen() -> bool {
    marker_path().is_some_and(|path| path.is_file())
}

/// Write the marker file so the splash is not shown again. Failures are silent:
/// the splash may simply replay on the next launch, which is harmless.
pub fn mark_seen() {
    if let Some(dir) = config_dir() {
        if std::fs::create_dir_all(&dir).is_ok() {
            let path = dir.join(".seen-splash");
            let _ = std::fs::write(&path, "basher splash seen\n");
        }
    }
}

/// Run the animated splash. Blocks until it finishes or a key is pressed
/// (after the skip grace window).
///
/// Keystrokes typed while the splash is up are **buffered and returned** so they
/// can be handed to the PTY shell that starts next: they are not eaten and they
/// cannot leak into the parent shell that launched Basher.
pub fn run() -> Result<Vec<u8>, AppError> {
    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(AppError::Io)?;
    execute!(stdout, EnterAlternateScreen, Hide).map_err(AppError::Io)?;

    let animation_result = animation_loop();

    // Collect anything still queued when the animation stopped: key bytes join
    // the type-ahead buffer, other events are consumed and ignored.
    let mut typeahead = match &animation_result {
        Ok(bytes) => bytes.clone(),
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

/// Translate a crossterm event into shell type-ahead bytes, if it is one.
fn collect_event(evt: Event, out: &mut Vec<u8>) {
    match evt {
        Event::Key(key) => {
            if let InputAction::Raw(bytes) = input::from_key(key) {
                out.extend_from_slice(&bytes);
            }
        }
        Event::Paste(text) => {
            if let InputAction::Raw(bytes) = input::from_paste(&text) {
                out.extend_from_slice(&bytes);
            }
        }
        // Resize / mouse events are consumed and ignored.
        _ => {}
    }
}

/// The frame-by-frame animation. Returns the shell type-ahead collected from
/// input typed while the splash was up.
fn animation_loop() -> Result<Vec<u8>, AppError> {
    let backend = CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|err| AppError::Term(err.to_string()))?;

    let mut rng = Rng::new(0x9e3779b97f4a7c15);
    let mut particles = init_particles(&mut rng);

    let start = Instant::now();
    let mut frame: u64 = 0;
    let mut typeahead: Vec<u8> = Vec::new();
    let mut grace_collected = false;

    loop {
        // The terminal that drives the splash can disappear (a scripted
        // driver that exited): stop instead of spinning on a hung-up tty.
        if liveness::lost() {
            return Ok(typeahead);
        }
        let size = terminal.size().map_err(AppError::Io)?;
        let (width, height) = (size.width, size.height);

        terminal
            .draw(|f| {
                f.buffer_mut().reset();
                // Paint the theme background so the splash is dark on every
                // terminal profile (light profiles would show a white screen).
                let area = f.area();
                f.buffer_mut()
                    .set_style(area, Style::default().bg(theme::bg()));
                render_frame(f, &mut particles, &mut rng, width, height, frame);
            })
            .map_err(AppError::Io)?;

        // Stop on timeout.
        if start.elapsed() >= SPLASH_DURATION {
            break;
        }

        // During the grace window, do not even listen: key type-ahead and
        // startup events (e.g. an early resize) must not skip the splash.
        if start.elapsed() < SKIP_GRACE {
            std::thread::sleep(FRAME);
            frame += 1;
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
            // splash; its bytes — and everything queued behind it — still go to
            // the shell, nothing is eaten.
            let mut skip = false;
            match evt {
                Event::Key(key) => {
                    skip = true;
                    if let InputAction::Raw(bytes) = input::from_key(key) {
                        typeahead.extend_from_slice(&bytes);
                    }
                }
                Event::Paste(text) => {
                    if let InputAction::Raw(bytes) = input::from_paste(&text) {
                        typeahead.extend_from_slice(&bytes);
                    }
                }
                _ => {}
            }
            if skip {
                break;
            }
        }

        frame += 1;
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

/// Advance and draw one frame: particles plus the progressively typed word.
fn render_frame(
    f: &mut ratatui::Frame,
    particles: &mut [Particle],
    rng: &mut Rng,
    width: u16,
    height: u16,
    frame: u64,
) {
    let w = width.max(1) as f64;
    let h = height.max(1) as f64;

    // Update particle positions; respawn any that drift off-screen.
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
        let style = Style::default()
            .fg(Color::Cyan)
            .add_modifier(ratatui::style::Modifier::DIM);
        let x = (p.x as u16).min(width.saturating_sub(1));
        let y = (p.y as u16).min(height.saturating_sub(1));
        f.buffer_mut()[(x, y)].set_char(p.glyph).set_style(style);
    }

    // The word "basher", typed on one character at a time and centered.
    let typed = (frame / TYPE_EVERY_FRAMES) as usize;
    let shown: String = WORD.chars().take(typed.min(WORD.len())).collect();
    if !shown.is_empty() {
        let text_width = shown.chars().count() as u16;
        let x = width.saturating_sub(text_width) / 2;
        let y = height.saturating_div(2);
        let style = Style::default().fg(Color::Green).bold();
        for (i, ch) in shown.chars().enumerate() {
            f.buffer_mut()[(x + i as u16, y)]
                .set_char(ch)
                .set_style(style);
        }
    }
}
