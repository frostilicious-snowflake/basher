//! Animated splash screen: flying ASCII particles + the word `basher` typed on.
//!
//! Shown on first launch (no marker file) or when forced with `--splash`. Skippable
//! by any key. The marker file `~/.config/basher/.seen-splash` prevents re-showing.

use std::time::{Duration, Instant};

use crossterm::cursor::{Hide, Show};
use crossterm::event;
use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::style::{Color, Style};
use ratatui::Terminal;

use crate::error::AppError;

/// How long the splash plays at most (skippable earlier by any key).
const SPLASH_DURATION: Duration = Duration::from_millis(3500);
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

/// Run the animated splash. Blocks until it finishes or a key is pressed.
pub fn run() -> Result<(), AppError> {
    let mut stdout = std::io::stdout();
    terminal::enable_raw_mode().map_err(AppError::Io)?;
    execute!(stdout, EnterAlternateScreen, Hide).map_err(AppError::Io)?;

    let result = animation_loop();

    // Always restore the terminal, even if the animation failed partway.
    let _ = execute!(stdout, Show, LeaveAlternateScreen);
    let _ = terminal::disable_raw_mode();

    result
}

/// The frame-by-frame animation.
fn animation_loop() -> Result<(), AppError> {
    let backend = CrosstermBackend::new(std::io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|err| AppError::Term(err.to_string()))?;

    let mut rng = Rng::new(0x9e3779b97f4a7c15);
    let mut particles = init_particles(&mut rng);

    let start = Instant::now();
    let mut frame: u64 = 0;

    loop {
        let size = terminal.size().map_err(AppError::Io)?;
        let (width, height) = (size.width, size.height);

        terminal
            .draw(|f| {
                f.buffer_mut().reset();
                render_frame(f, &mut particles, &mut rng, width, height, frame);
            })
            .map_err(AppError::Io)?;

        // Stop on timeout or any key.
        if start.elapsed() >= SPLASH_DURATION {
            break;
        }
        if event::poll(FRAME).map_err(AppError::Io)? {
            let _ = event::read(); // Consume the key; it is the "skip" signal.
            break;
        }

        frame += 1;
    }

    Ok(())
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
            f.buffer_mut()[(x + i as u16, y)].set_char(ch).set_style(style);
        }
    }
}
