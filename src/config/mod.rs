//! Persistent configuration for Basher (`~/.config/basher/config.json`).
//!
//! The file is plain JSON (DC-006). Loading is tolerant: a missing file means
//! first launch and yields defaults, and a partial/legacy file loads with
//! every missing field filled in from its default. Only genuinely malformed
//! JSON is an error.
//!
//! All read/write entry points take an explicit path (`load_from` / `save_to`)
//! so unit tests never touch the real home directory; `load` / `save` are thin
//! wrappers that resolve the real path.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// How the LLM backend is addressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmMode {
    /// Any OpenAI-compatible HTTP endpoint (the default; the wizard writes this).
    // Explicit rename: plain snake_case would emit "open_ai_compatible", but the
    // documented config schema (task card 002) spells it "openai_compatible".
    #[default]
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
    /// A native, non-HTTP backend (placeholder for the future).
    Native,
    /// AI features off: pure-terminal Basher (what the wizard's Skip writes).
    Disabled,
}

/// When the startup banner — the ASCII wordmark printed above the first prompt
/// (card 040/066) — is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BannerMode {
    /// Every launch. The default: the wordmark sits above the prompt on every
    /// start and scrolls away with output.
    #[default]
    Always,
    /// Only the very first launch (marker-file based, `.seen-banner`).
    FirstLaunch,
    /// Never.
    Never,
}

/// LLM connection settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct LlmConfig {
    pub mode: LlmMode,
    /// Only meaningful for [`LlmMode::Native`]: the curated model Basher runs
    /// itself (see `sidecar::llamacpp::CURATED_MODELS`). `base_url`, `api_key`
    /// and `model` are resolved from the live sidecar at runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_model: Option<String>,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// Model context size in tokens; `0` means "unset / auto-detect".
    pub context_size: u64,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            mode: LlmMode::default(),
            local_model: None,
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key: String::new(),
            model: "gpt-4o".to_owned(),
            context_size: 0,
        }
    }
}

impl LlmConfig {
    /// The context window actually used. A managed local model has a sane
    /// default (8k) even when the config still carries `0` from an endpoint
    /// setup; an explicit value always wins.
    #[must_use]
    pub fn effective_context_size(&self) -> u64 {
        if self.mode == LlmMode::Native && self.context_size == 0 {
            crate::sidecar::llamacpp::DEFAULT_CONTEXT_SIZE
        } else {
            self.context_size
        }
    }
}

/// Settings for a single tool.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct ToolConfig {
    pub enabled: bool,
    /// Only meaningful for tools that talk to a server (e.g. SearXNG).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// SearXNG only (DC-037): `true` means Basher manages its own instance —
    /// the sidecar in `src/sidecar/searxng.rs` — and `base_url` is ignored in
    /// favour of that instance's dynamically allocated port. `false` means
    /// `base_url` points at a server the user runs. Default **false**: an
    /// existing instance is never hijacked.
    pub managed: bool,
}

/// Journal + snapshot settings (DC-024, task card 013).
///
/// The journal records every command line that reaches the shell (human or
/// AI) in an append-only `journal/commands.jsonl`; destructively-affected
/// files are snapshot into content-addressed `snapshots/` blobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct JournalConfig {
    /// Master switch. Off means no journaling, no snapshots, no pruning.
    pub enabled: bool,
    /// Age (days) beyond which journal entries are pruned at startup.
    pub retention_days: u32,
    /// Total size cap (bytes) for the snapshots directory; pruned at startup.
    pub retention_bytes: u64,
    /// Per-file snapshot cap (bytes); larger files are stored as a
    /// `partial` snapshot of the first N bytes.
    pub max_snapshot_bytes: u64,
    /// Guard a restore against edits made outside basher (task 029): when
    /// the current content does not match the record's post-command
    /// fingerprint, the `:undo` restore shows a hard warning and requires
    /// a second confirmation. Default **on** — the safe default; off
    /// restores the old one-key behavior.
    pub verify_external: bool,
}

impl Default for JournalConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            retention_days: 14,
            // 200 MiB
            retention_bytes: 200 * 1024 * 1024,
            // 100 MiB
            max_snapshot_bytes: 100 * 1024 * 1024,
            verify_external: true,
        }
    }
}

/// NL→command memory settings (task 023/028, DC-027).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct MemoryConfig {
    /// Strict cwd scoping (task 028): memory hits only fire for entries
    /// whose cwd matches the shell's current cwd exactly (normalized).
    /// Default **true** — the owner is drift-averse: a phrase remembered
    /// in one directory should not surface in another (the fuzzy tier's
    /// cwd *bonus* stays as the ranking hint when the flag is off).
    pub same_cwd_only: bool,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            same_cwd_only: true,
        }
    }
}

/// AI-notes settings (task 054, DC-049): the `remember`/`recall`/`forget`
/// tools and the notes index in the system prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct NotesConfig {
    /// Whether the model may write and read durable notes. Default **true**:
    /// the store is small, local, user-inspectable (`:notes`) and is what makes
    /// facts survive a session.
    pub enabled: bool,
}

impl Default for NotesConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// When the agent's `run_command` asks for approval (task 109, DC-096).
///
/// This is the config half of the runtime approval policy: the three
/// agent-construction sites read it, `:go`/`:go off` are its runtime form
/// (`auto`), and the settings panel has the matching row (DC-050). The
/// spelling is the one the card pins; the default is [`Self::ConfirmRisky`],
/// which is the safe one and the one nothing changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicyConfig {
    /// Ask only for commands the destructive heuristic flags. The default.
    #[default]
    ConfirmRisky,
    /// Ask for every command.
    ConfirmAll,
    /// Never ask — the runtime "go mode" (`:go`). The hard-deny set and
    /// read-only mode still refuse (DC-096).
    Auto,
}

impl ApprovalPolicyConfig {
    /// The next value in the settings row's cycle: risky → all → auto.
    #[must_use]
    pub fn cycle(self) -> Self {
        match self {
            Self::ConfirmRisky => Self::ConfirmAll,
            Self::ConfirmAll => Self::Auto,
            Self::Auto => Self::ConfirmRisky,
        }
    }

    /// The catalogue key of the value's label (`settings-approval-policy-<key>`).
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::ConfirmRisky => "confirm-risky",
            Self::ConfirmAll => "confirm-all",
            Self::Auto => "auto",
        }
    }

    /// Whether this value is the runtime "go mode" — the one the strip, the
    /// prompt marker and the turn-end announcement all key on.
    #[must_use]
    pub const fn is_auto(self) -> bool {
        matches!(self, Self::Auto)
    }
}

/// Agent behaviour settings (task 109, DC-096).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct AgentSettings {
    /// When a command the agent wants to run asks for approval.
    pub approval_policy: ApprovalPolicyConfig,
}

/// Per-tool toggles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct ToolsConfig {
    pub open_terminal: ToolConfig,
    pub searxng: ToolConfig,
    /// Page fetching (task 050): a `fetch_url` tool that returns a web page as
    /// Markdown. Off by default.
    pub fetch: FetchConfig,
    pub journal: JournalConfig,
    pub memory: MemoryConfig,
    /// AI notes (task 054, DC-049). On by default.
    pub notes: NotesConfig,
}

/// Page fetching (task 050): either Basher's own browserless fetcher
/// (`managed`) or an already-running crawl4ai server (`base_url`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "snake_case")]
pub struct FetchConfig {
    /// Whether the `fetch_url` tool is offered to the agent at all.
    pub enabled: bool,
    /// An external crawl4ai server's base URL (e.g. `http://localhost:11235`);
    /// when set it wins over the managed fetcher, and it renders JavaScript.
    pub base_url: Option<String>,
    /// The bearer token for that server, when it requires one.
    pub api_key: Option<String>,
    /// Use Basher's own fetcher: a private uv environment running trafilatura
    /// (no browser, no system packages, ≈20 MB).
    pub managed: bool,
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            open_terminal: ToolConfig {
                enabled: true,
                base_url: None,
                managed: false,
            },
            searxng: ToolConfig {
                enabled: false,
                base_url: Some("http://localhost:8888".to_owned()),
                managed: false,
            },
            fetch: FetchConfig::default(),
            journal: JournalConfig::default(),
            memory: MemoryConfig::default(),
            notes: NotesConfig::default(),
        }
    }
}

/// The per-effect animation switches (task 097, DC-084).
///
/// Each field is one `ui.animation.<name>` key and one registered effect; the
/// rows in `:settings` are built from the effect registry, so adding an effect
/// adds its field here and its row there. `serde(default)` means an old config
/// (written before the effect existed) loads with the effect **on**, which is
/// the same default a fresh config gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct AnimationConfig {
    /// The side panel slides/wipes in and out (card 098).
    pub panel: bool,
    /// The conversation flows between the grid and the panel (card 099).
    pub transcript: bool,
    /// `clear` vacuums the characters into the centre (card 100).
    pub clear: bool,
    /// New output drops in line by line (card 101).
    pub output: bool,
    /// Basher's own surfaces fade or slide in (card 102).
    pub modal: bool,
    /// A beat on the prompt when a line is submitted (card 103).
    pub prompt: bool,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            panel: true,
            transcript: true,
            clear: true,
            output: true,
            modal: true,
            prompt: true,
        }
    }
}

impl AnimationConfig {
    /// Whether the effect with this registry key is switched on. The registry
    /// keys are the field names (`panel`, `transcript`, …), so this is the one
    /// place that maps a name to a field — and it is a cold path (the resolved
    /// decision is cached in the registry).
    #[must_use]
    pub fn enabled(&self, key: &str) -> bool {
        match key {
            "transcript" => self.transcript,
            "clear" => self.clear,
            "output" => self.output,
            "modal" => self.modal,
            "prompt" => self.prompt,
            // Unknown (or `panel`, the default) → on: a tolerant default,
            // like the theme/language words.
            _ => self.panel,
        }
    }

    /// Flip the effect with this registry key (the settings row's toggle).
    pub fn toggle(&mut self, key: &str) {
        let field = match key {
            "transcript" => &mut self.transcript,
            "clear" => &mut self.clear,
            "output" => &mut self.output,
            "modal" => &mut self.modal,
            "prompt" => &mut self.prompt,
            _ => &mut self.panel,
        };
        *field = !*field;
    }
}

/// UI settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct UiConfig {
    pub theme: String,
    /// The UI language (task 078, DC-066): `"auto"` follows the system locale
    /// (resolved via `sys-locale`, English when unknown) and is the default;
    /// `"en"`/`"sv"` select a language directly. An unknown value resolves to
    /// English at runtime (tolerant, like the `ui.splash` words).
    #[serde(default = "language_default")]
    pub language: String,
    /// Whether the splash screen plays at startup (DC-058). On by default:
    /// the splash shows on **every** launch unless it is turned off. `--splash`
    /// always forces it, and a non-tty run prints one plain line instead.
    ///
    /// A plain bool, but the deserializer still accepts the pre-DC-058
    /// spelling (`"first_launch"`/`"always"` → on, `"never"` → off) so an old
    /// config file keeps working.
    #[serde(default = "splash_default", deserialize_with = "de_splash")]
    pub splash: bool,
    /// The startup banner above the first prompt (card 040/066).
    pub banner: BannerMode,
    /// The maximum visible width of the AI's text (task 043): long answers
    /// wrap here instead of running the full width of a wide terminal. `0`
    /// means "use the whole terminal width" (the pre-043 behaviour).
    pub text_width: u16,
    /// Whether Basher animates at all (task 097, DC-084): the **master**
    /// switch, on by default. Off means every effect is instant — the panel
    /// snaps, `clear` blanks, output appears at once — and the animation
    /// registry does no per-frame work and never keeps the loop awake.
    ///
    /// The environment can also refuse (no colour, reduced motion, `tmux`);
    /// see `anim::allowed`.
    #[serde(default = "animations_default")]
    pub animations: bool,
    /// The per-effect switches, honoured only while [`Self::animations`] is on.
    /// One field per registered effect; the `:settings` rows are built from
    /// the registry, so the panel and the config always agree.
    pub animation: AnimationConfig,
    /// Whether the ghost-text suggestion runs (task 018): type a natural-
    /// language line at the shell prompt and Basher paints a suggested command
    /// as a dim suffix. On by default; off means no suggestion is ever
    /// requested, painted or accepted (the `→` acceptance is inert; `Tab` is
    /// always the shell's completion either way — DC-112).
    ///
    /// It is a *UI* switch rather than an `llm` one because it governs what the
    /// prompt shows and accepts, not which model answers a turn.
    #[serde(default = "ghost_default")]
    pub ghost: bool,
}

/// The serde/`Default` value of `ui.animations`: on unless turned off — the
/// one switch the owner asked for, and the master of every effect.
#[must_use]
pub const fn animations_default() -> bool {
    true
}

/// The default maximum AI-text width (columns); see [`UiConfig::text_width`].
pub const DEFAULT_TEXT_WIDTH: u16 = 100;

/// The serde/`Default` value of `ui.ghost`: on unless turned off (task 018's
/// suggestion is opt-out, not opt-in).
#[must_use]
pub const fn ghost_default() -> bool {
    true
}

/// The serde/`Default` value of `ui.language`: follow the system locale.
#[must_use]
pub fn language_default() -> String {
    "auto".to_owned()
}

/// The serde/`Default` value of `ui.splash`: the splash is on unless turned off.
#[must_use]
pub const fn splash_default() -> bool {
    true
}

/// Deserialize `ui.splash`, accepting the pre-DC-058 word spelling.
///
/// `"first_launch"` and `"always"` both meant "the splash plays" and `"never"`
/// meant it does not; there is no way to express "only the first launch" any
/// more (DC-058), so both words map to on and every launch plays it.
fn de_splash<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Bool(bool),
        Word(String),
    }
    match Raw::deserialize(deserializer)? {
        Raw::Bool(on) => Ok(on),
        Raw::Word(word) => match word.as_str() {
            "never" | "off" | "false" => Ok(false),
            "always" | "first_launch" | "on" | "true" => Ok(true),
            other => Err(serde::de::Error::custom(crate::i18n::ta(
                "mod-ui-splash-expected-true-or-false-got",
                &[("other", format!("{other}"))],
            ))),
        },
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "dark".to_owned(),
            language: language_default(),
            splash: splash_default(),
            banner: BannerMode::default(),
            text_width: DEFAULT_TEXT_WIDTH,
            animations: animations_default(),
            animation: AnimationConfig::default(),
            ghost: ghost_default(),
        }
    }
}

impl UiConfig {
    /// The content width for a terminal of `term_width` columns: the
    /// configured cap, or the terminal width when the cap is unset (0) or
    /// wider than the terminal. Never 0.
    #[must_use]
    pub fn content_width(&self, term_width: u16) -> u16 {
        let cap = if self.text_width == 0 {
            term_width
        } else {
            self.text_width.min(term_width)
        };
        cap.max(1)
    }
}

/// The full Basher configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "snake_case")]
pub struct Config {
    pub llm: LlmConfig,
    pub tools: ToolsConfig,
    pub ui: UiConfig,
    /// Agent behaviour (task 109, DC-096): the approval policy behind
    /// `:go` and the settings row.
    pub agent: AgentSettings,
}

/// An XDG override from the environment, when set and non-empty.
///
/// `dirs` honors XDG on Linux only; implementing the override here keeps the
/// same explicit isolation on every platform (the PTY smoke harnesses point
/// `XDG_CONFIG_HOME`/`XDG_STATE_HOME`/`XDG_DATA_HOME` at a temp root, and on
/// macOS `dirs` would otherwise ignore them and touch the real home).
fn xdg_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The Basher config directory (`~/.config/basher`, or
/// `~/Library/Application Support/basher` on macOS), if resolvable.
///
/// The single path seam (DC-025): every per-feature folder (skills/,
/// plugins/, sessions/, …) derives from this — never inline `~/.config`
/// (or any other path convention) elsewhere.
#[must_use]
pub fn config_dir() -> Option<PathBuf> {
    xdg_dir("XDG_CONFIG_HOME")
        .or_else(dirs::config_dir)
        .map(|dir| dir.join("basher"))
}

/// The Basher data directory (`~/.local/share/basher`, or
/// `~/Library/Application Support/basher` on macOS), if resolvable.
///
/// Used for large per-user installs (the shared `uv` environment and the
/// managed sidecar trees), not for settings.
#[must_use]
pub fn data_dir() -> Option<PathBuf> {
    xdg_dir("XDG_DATA_HOME")
        .or_else(dirs::data_dir)
        .map(|dir| dir.join("basher"))
}

/// The Basher state directory (`~/.local/state/basher`), if resolvable.
///
/// `dirs::state_dir()` is Linux-only — it returns `None` on macOS, where
/// there is no XDG state root. Falling back to [`data_dir`] keeps logs and
/// service installs under `~/Library/Application Support/basher` on macOS
/// instead of silently disabling every stateful feature (the sidecars,
/// tracing and the stderr log all hang off this path).
#[must_use]
pub fn state_dir() -> Option<PathBuf> {
    xdg_dir("XDG_STATE_HOME")
        .or_else(dirs::state_dir)
        .map(|dir| dir.join("basher"))
        .or_else(data_dir)
}

/// Path of the config file (`~/.config/basher/config.json`), if resolvable.
#[must_use]
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.json"))
}

/// Whether this is the first launch (no config file exists yet).
#[must_use]
pub fn first_launch() -> bool {
    !config_path().is_some_and(|path| path.is_file())
}

impl Config {
    /// Load the config from the real path; defaults when the file is missing.
    pub fn load() -> Result<Config, AppError> {
        match config_path() {
            Some(path) => Self::load_from(&path),
            // No resolvable config dir (e.g. no HOME): run with defaults.
            None => Ok(Config::default()),
        }
    }

    /// Load the config from `path`. A missing file yields defaults (that is
    /// also what "first launch" means); malformed JSON is an error.
    pub fn load_from(path: &Path) -> Result<Config, AppError> {
        if !path.is_file() {
            return Ok(Config::default());
        }
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|err| {
            AppError::Config(crate::i18n::ta(
                "mod-malformed-config-file-err",
                &[
                    ("arg1", format!("{}", path.display())),
                    ("err", format!("{err}")),
                ],
            ))
        })
    }

    /// Save the config to the real path, creating the parent directory if needed.
    pub fn save(&self) -> Result<(), AppError> {
        match config_path() {
            Some(path) => self.save_to(&path),
            None => Err(AppError::Config(
                crate::i18n::t("mod-no-config-directory-available").to_owned(),
            )),
        }
    }

    /// Save pretty JSON to `path`, creating the parent directory if needed.
    pub fn save_to(&self, path: &Path) -> Result<(), AppError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|err| {
            AppError::Config(crate::i18n::ta(
                "mod-failed-to-serialize-config-err",
                &[("err", format!("{err}"))],
            ))
        })?;
        std::fs::write(path, json)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique temp path that never touches the real home directory.
    fn temp_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("basher-test-{}-{nanos}-{name}", std::process::id()))
    }

    #[test]
    fn round_trip_save_load() {
        let mut config = Config::default();
        config.llm.mode = LlmMode::Native;
        config.llm.api_key = "sk-test".to_owned();
        config.llm.context_size = 4096;
        config.tools.searxng.enabled = true;
        config.ui.theme = "light".to_owned();
        config.ui.splash = false;

        let path = temp_path("round-trip.json");
        config.save_to(&path).unwrap();
        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(config, loaded);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_yields_defaults() {
        let path = temp_path("missing.json");
        let config = Config::load_from(&path).unwrap();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn partial_legacy_file_loads_with_defaults() {
        let path = temp_path("partial.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"llm": {"model": "x"}}"#).unwrap();

        let config = Config::load_from(&path).unwrap();
        assert_eq!(config.llm.model, "x");
        // Everything missing falls back to the schema defaults.
        assert_eq!(config.llm.mode, LlmMode::OpenAiCompatible);
        assert_eq!(config.llm.base_url, "https://api.openai.com/v1");
        assert_eq!(config.llm.api_key, "");
        assert_eq!(config.llm.context_size, 0);
        assert!(config.tools.open_terminal.enabled);
        assert!(!config.tools.searxng.enabled);
        assert_eq!(config.ui.theme, "dark");
        assert_eq!(config.ui.language, "auto");
        assert!(config.ui.splash, "the splash is on by default");
        let _ = std::fs::remove_file(&path);
    }

    /// DC-058: `ui.splash` was a three-word enum. The old words still load as
    /// the plain on/off bool they now mean, so an existing config keeps
    /// working (and both "on" words now play the splash every launch).
    #[test]
    fn a_legacy_splash_word_still_loads() {
        for (word, expected) in [("first_launch", true), ("always", true), ("never", false)] {
            let path = temp_path(&format!("splash-{word}.json"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                format!(r#"{{"ui": {{"splash": "{word}"}}}}"#).as_bytes(),
            )
            .unwrap();
            let config = Config::load_from(&path).unwrap();
            assert_eq!(config.ui.splash, expected, "ui.splash = {word:?}");
            let _ = std::fs::remove_file(&path);
        }

        let path = temp_path("splash-bool.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"ui": {"splash": false}}"#).unwrap();
        assert!(!Config::load_from(&path).unwrap().ui.splash);
        let _ = std::fs::remove_file(&path);
    }

    /// DC-066: `ui.language` defaults to `auto` and round-trips; an unknown
    /// value still loads (it resolves to English at runtime, so the config
    /// parse is tolerant).
    #[test]
    fn language_defaults_to_auto_and_accepts_any_value() {
        assert_eq!(Config::default().ui.language, "auto");

        let path = temp_path("language.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"ui": {"language": "sv"}}"#).unwrap();
        assert_eq!(Config::load_from(&path).unwrap().ui.language, "sv");

        let mut config = Config::default();
        config.ui.language = "sv".to_owned();
        config.save_to(&path).unwrap();
        assert_eq!(Config::load_from(&path).unwrap().ui.language, "sv");
        let _ = std::fs::remove_file(&path);
    }

    /// Task 097 (DC-084): the animation master and the per-effect switches
    /// default on, round-trip, and an older config that carries neither loads
    /// with every effect on (the tolerant-default rule).
    #[test]
    fn animations_default_on_and_round_trip() {
        let default = Config::default();
        assert!(default.ui.animations, "the master is on by default");
        assert!(default.ui.animation.panel);
        assert!(default.ui.animation.transcript);
        assert!(default.ui.animation.clear);
        assert!(default.ui.animation.output);
        assert!(default.ui.animation.modal);
        assert!(default.ui.animation.prompt);

        let path = temp_path("animations.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"ui": {"animations": false, "animation": {"clear": false}}}"#,
        )
        .unwrap();
        let config = Config::load_from(&path).unwrap();
        assert!(!config.ui.animations);
        assert!(!config.ui.animation.clear);
        assert!(config.ui.animation.output, "an unset effect stays on");

        // The whole shape round-trips through the file.
        let round_trip = temp_path("animations-round-trip.json");
        config.save_to(&round_trip).unwrap();
        assert_eq!(Config::load_from(&round_trip).unwrap(), config);

        // The key → field mapping the registry and the settings rows share.
        let mut animation = AnimationConfig::default();
        assert!(animation.enabled("prompt"));
        animation.toggle("prompt");
        assert!(!animation.prompt && !animation.enabled("prompt"));
        assert!(
            animation.enabled("panel"),
            "an untouched field is unchanged"
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&round_trip);
    }

    /// Task 109 (DC-096): `agent.approval_policy` defaults to the safe
    /// `confirm_risky`, round-trips, and an older config that carries no
    /// `agent` section at all loads with the default (the tolerant rule).
    #[test]
    fn approval_policy_defaults_to_confirm_risky_and_round_trips() {
        assert_eq!(
            Config::default().agent.approval_policy,
            ApprovalPolicyConfig::ConfirmRisky
        );
        assert_eq!(ApprovalPolicyConfig::default().key(), "confirm-risky");
        // The cycle the settings row walks, and its catalogue keys.
        assert_eq!(
            ApprovalPolicyConfig::ConfirmRisky.cycle(),
            ApprovalPolicyConfig::ConfirmAll
        );
        assert_eq!(
            ApprovalPolicyConfig::ConfirmAll.cycle(),
            ApprovalPolicyConfig::Auto
        );
        assert_eq!(
            ApprovalPolicyConfig::Auto.cycle(),
            ApprovalPolicyConfig::ConfirmRisky
        );
        assert_eq!(ApprovalPolicyConfig::ConfirmAll.key(), "confirm-all");
        assert_eq!(ApprovalPolicyConfig::Auto.key(), "auto");
        assert!(ApprovalPolicyConfig::Auto.is_auto());
        assert!(!ApprovalPolicyConfig::ConfirmRisky.is_auto());

        // The documented JSON spellings.
        assert_eq!(
            serde_json::to_string(&ApprovalPolicyConfig::Auto).unwrap(),
            r#""auto""#
        );
        assert_eq!(
            serde_json::from_str::<ApprovalPolicyConfig>(r#""confirm_all""#).unwrap(),
            ApprovalPolicyConfig::ConfirmAll
        );

        // A config written before the field existed loads with the default.
        let path = temp_path("approval-legacy.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"llm": {"model": "x"}}"#).unwrap();
        assert_eq!(
            Config::load_from(&path).unwrap().agent.approval_policy,
            ApprovalPolicyConfig::ConfirmRisky
        );
        let _ = std::fs::remove_file(&path);

        // And the whole shape round-trips through the file.
        let mut config = Config::default();
        config.agent.approval_policy = ApprovalPolicyConfig::Auto;
        let round_trip = temp_path("approval-round-trip.json");
        config.save_to(&round_trip).unwrap();
        let loaded = Config::load_from(&round_trip).unwrap();
        assert_eq!(loaded, config);
        assert_eq!(loaded.agent.approval_policy, ApprovalPolicyConfig::Auto);
        let _ = std::fs::remove_file(&round_trip);
    }

    #[test]
    fn malformed_json_is_an_error() {
        let path = temp_path("malformed.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{not json").unwrap();

        let err = Config::load_from(&path).unwrap_err();
        assert!(matches!(err, AppError::Config(_)));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn llm_mode_serialization_matches_the_documented_schema() {
        // Task card 002 pins the exact JSON spellings.
        assert_eq!(
            serde_json::to_string(&LlmMode::OpenAiCompatible).unwrap(),
            r#""openai_compatible""#
        );
        assert_eq!(
            serde_json::to_string(&LlmMode::Native).unwrap(),
            r#""native""#
        );
        assert_eq!(
            serde_json::to_string(&LlmMode::Disabled).unwrap(),
            r#""disabled""#
        );
        assert_eq!(
            serde_json::from_str::<LlmMode>(r#""openai_compatible""#).unwrap(),
            LlmMode::OpenAiCompatible
        );
    }

    #[test]
    fn content_width_honours_the_cap_and_the_terminal() {
        let mut ui = UiConfig::default();
        assert_eq!(ui.text_width, DEFAULT_TEXT_WIDTH);
        // The default cap applies on a wide terminal and yields to a
        // narrower one.
        assert_eq!(ui.content_width(200), DEFAULT_TEXT_WIDTH);
        assert_eq!(ui.content_width(80), 80);
        // 0 = the whole terminal width (the pre-043 behaviour).
        ui.text_width = 0;
        assert_eq!(ui.content_width(200), 200);
        // A cap wider than the terminal never widens it, and never 0.
        ui.text_width = 300;
        assert_eq!(ui.content_width(200), 200);
        assert_eq!(ui.content_width(0), 1);
    }
}
