//! Basher's managed llama.cpp sidecar (card 073, DC-062).
//!
//! Basher runs the *official* pinned `llama-server` for the detected backend
//! ([`crate::sidecar::release`], [`crate::sidecar::gpu`]) — never a binary
//! Basher built itself — and downloads one curated GGUF on demand. The server
//! speaks the OpenAI API, so the rest of Basher keeps using the single
//! OpenAI-compatible client path: `llm.mode = "native"` is resolved at runtime
//! to `http://127.0.0.1:<port>/v1`.
//!
//! Lifecycle mirrors the Open Terminal and SearXNG sidecars (DC-014, DC-037):
//! dynamic loopback port, state file, log file, reuse-if-healthy-and-same-model
//! (and same runtime flavor), process-wide lock, and SIGTERM teardown when
//! Basher exits or the mode changes away from Native, so the VRAM is freed.
//!
//! Binary sources, in order (DC-062: no fallback, no embed):
//! 1. `BASHER_LLAMA_SERVER` (explicit override, also used by tests),
//! 2. the installed official runtime for the decided flavor,
//! 3. nothing — a clear "install it" error, never a silent downgrade.
//!
//! The context size is a *request*: llama.cpp's `--fit` caps it to the free
//! device memory, so the server's own `/props` answer is the effective value
//! ([`server_props`]) and the number the client accounts against.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, MutexGuard,
};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::sidecar::gpu::Flavor;
use crate::sidecar::{free_port, open_log_file, pid_alive, terminate_pid};

/// The pinned upstream release tag (the same value the runtime catalog and
/// the install directory are keyed by).
pub const LLAMACPP_TAG: &str = crate::sidecar::release::TAG;
/// The floor `--fit-ctx` keeps when llama.cpp's `--fit` has to shrink the
/// context to fit the device memory (DC-062).
pub const FIT_CTX_FLOOR: u64 = 8192;

/// Default context window for a managed local model. Editable in the wizard
/// and `:settings`; the RAM estimate is based on this value.
pub const DEFAULT_CONTEXT_SIZE: u64 = 8192;

/// How long a fresh server may take to load weights and become healthy.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(300);
const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(500);
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const REUSE_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Process-wide lifecycle lock: the wizard's download/start thread and an
/// agent turn must never race into two servers sharing one state file.
static LLAMA_LOCK: Mutex<()> = Mutex::new(());

fn llama_lock() -> MutexGuard<'static, ()> {
    match LLAMA_LOCK.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// One of the curated GGUF models Basher knows how to install and run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuratedModel {
    /// Stable id persisted in `llm.local_model`.
    pub id: &'static str,
    /// Human label for the wizard/settings.
    pub label: &'static str,
    /// Hugging Face repository.
    pub repo: &'static str,
    /// File inside the repository.
    pub file: &'static str,
    /// Exact byte size measured from Hugging Face (verified after download).
    pub download_bytes: u64,
    /// Conservative RAM estimate at [`DEFAULT_CONTEXT_SIZE`].
    pub ram_bytes_8k: u64,
    /// The model's own maximum context (the policy never requests more).
    pub ctx_max: u64,
    /// What the model needs on a *GPU* to run at 128k: the weights plus the
    /// 8-bit KV cache plus working room (measured bottom-up in
    /// `plans/073-native-runtime.md`). The policy picks the largest model in
    /// its list whose figure fits the detected VRAM.
    pub vram_bytes_128k: u64,
    /// Whether the model reliably calls tools through llama.cpp's `--jinja`
    /// chat template. All three curated models do (DC-015).
    pub tool_calling: bool,
    /// Whether the onboarding wizard offers it. The 9B model is intentionally
    /// settings-only: it is a large first-run download.
    pub in_wizard: bool,
}

/// The three curated models. Sizes are the live Hugging Face
/// `Content-Length` values as of 2026-11-13; the download records and verifies
/// them rather than trusting the card's older estimates.
pub const CURATED_MODELS: [CuratedModel; 3] = [
    CuratedModel {
        id: "gemma-4-e2b",
        label: "Gemma 4 E2B (QAT Q4)",
        repo: "unsloth/gemma-4-E2B-it-qat-GGUF",
        file: "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf",
        download_bytes: 2_620_370_976,
        ram_bytes_8k: 4_294_967_296,
        ctx_max: 131_072,
        vram_bytes_128k: 3_100_000_000,
        tool_calling: true,
        in_wizard: true,
    },
    CuratedModel {
        id: "gemma-4-e4b",
        label: "Gemma 4 E4B (QAT Q4)",
        repo: "unsloth/gemma-4-E4B-it-qat-GGUF",
        file: "gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf",
        download_bytes: 4_215_695_776,
        ram_bytes_8k: 6_442_450_944,
        ctx_max: 131_072,
        vram_bytes_128k: 5_200_000_000,
        tool_calling: true,
        in_wizard: true,
    },
    CuratedModel {
        id: "qwen3.5-9b-fable",
        label: "Qwen 3.5 9B Fable (IQ4_NL)",
        repo: "DavidAU/Qwen3.5-9B-The-Defiant-Fable-Uncensored-Heretic-NEO-IMATRIX-MAX-MTP-GGUF",
        file: "Qwen3.5-9B-The-Defiant-Fable-Uncnr-Heretic-NEO-MAX-IQ4_NL.gguf",
        download_bytes: 6_618_098_976,
        ram_bytes_8k: 9_663_676_416,
        ctx_max: 131_072,
        vram_bytes_128k: 10_500_000_000,
        tool_calling: true,
        in_wizard: false,
    },
];

/// Look up a curated model by its stable id.
#[must_use]
pub fn model(id: &str) -> Option<&'static CuratedModel> {
    CURATED_MODELS.iter().find(|candidate| candidate.id == id)
}

/// The model selected when the user picks "local model" for the first time.
#[must_use]
pub fn default_model() -> &'static CuratedModel {
    &CURATED_MODELS[1]
}

/// Models offered during onboarding (E2B and E4B only).
pub fn wizard_models() -> impl Iterator<Item = &'static CuratedModel> {
    CURATED_MODELS
        .iter()
        .filter(|candidate| candidate.in_wizard)
}

/// The Hugging Face download URL. `main` keeps the URL stable; the exact size
/// is still verified after every download.
#[must_use]
pub fn download_url(candidate: &CuratedModel) -> String {
    format!(
        "https://huggingface.co/{}/resolve/main/{}",
        candidate.repo, candidate.file
    )
}

/// A compact decimal size for UI labels ("2.6 GB").
#[must_use]
pub fn display_size(bytes: u64) -> String {
    const GB: f64 = 1_000_000_000.0;
    const MB: f64 = 1_000_000.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else {
        format!("{:.0} MB", value / MB)
    }
}

/// The paths a managed llama.cpp installation uses.
#[derive(Debug, Clone)]
pub struct LlamaPaths {
    /// Install root: models, the extracted server, and no user config.
    pub root: PathBuf,
    /// Runtime state (`~/.config/basher/llama.json`).
    pub state_file: PathBuf,
    /// Server stdout/stderr (`~/.local/state/basher/llama.log`).
    pub log_file: PathBuf,
}

impl LlamaPaths {
    /// Real paths, or `None` when no home/state directory is resolvable.
    #[must_use]
    pub fn default_dirs() -> Option<Self> {
        // The shared path seam (DC-025): `config::state_dir()` already falls
        // back to the data directory on platforms without an XDG state root,
        // and honoring the `XDG_*` overrides keeps the sidecar inside the PTY
        // smokes' temp root on macOS, where `dirs` would ignore them (DC-056).
        let state = crate::config::state_dir()?;
        let root = state.join("llama");
        let config = crate::config::config_dir()?;
        Some(Self {
            state_file: config.join("llama.json"),
            log_file: state.join("llama.log"),
            root,
        })
    }

    /// Explicit root for tests; state and log stay inside it.
    #[cfg(test)]
    #[must_use]
    pub fn for_root(root: PathBuf) -> Self {
        Self {
            state_file: root.join("llama.json"),
            log_file: root.join("llama.log"),
            root,
        }
    }

    #[must_use]
    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// Where a pinned official runtime for `flavor` lives
    /// (`<root>/runtime/<flavor>-<tag>/`, DC-062).
    #[must_use]
    pub fn runtime_dir(&self, flavor: crate::sidecar::gpu::Flavor) -> PathBuf {
        self.root
            .join("runtime")
            .join(format!("{}-{}", flavor.key(), crate::sidecar::release::TAG))
    }

    /// Where downloaded runtime archives are cached (verified before use, so
    /// they are reusable and never unpacked twice).
    #[must_use]
    pub fn archives_dir(&self) -> PathBuf {
        self.root.join("runtime").join(".archives")
    }

    #[must_use]
    pub fn model_path(&self, candidate: &CuratedModel) -> PathBuf {
        self.models_dir().join(candidate.file)
    }
}

pub fn server_exe_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// A running instance, as handed to the app/agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlamaInfo {
    pub pid: u32,
    pub port: u16,
    pub model: String,
    /// The context the server actually serves: the requested size capped by
    /// llama.cpp's `--fit` to the free device memory (`/props`). This is the
    /// number the client's accounting, ring, and compaction use (DC-062).
    pub ctx_size: u64,
    /// The runtime flavor that is running (`metal-arm64`, `vulkan-x64`, …).
    pub flavor: String,
    /// `true` when this call started the process (vs. reusing a healthy one).
    pub started: bool,
}

impl LlamaInfo {
    /// The OpenAI-compatible base URL the existing `LlmClient` expects.
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }
}

/// The runtime state persisted to `llama.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlamaState {
    pub pid: u32,
    pub port: u16,
    /// Curated model id.
    pub model: String,
    pub ctx_size: u64,
    /// Identity of the server binary (release tag + flavor + digest).
    pub binary: String,
    /// The runtime flavor that is running, so the UI can name the backend and
    /// a flavor change restarts the server.
    #[serde(default)]
    pub flavor: String,
    pub started_at: String,
}

/// A stage of a managed-model operation, for progress reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlamaStage {
    /// A GGUF is downloading (resumable).
    Downloading,
    /// The server process is starting and loading weights.
    Starting,
    /// The server is healthy and usable.
    Ready,
    /// The operation failed; `detail` carries the reason.
    Failed,
}

/// A progress report from download/start. Download stages fill `received` and
/// `total`; other stages leave them at zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlamaProgress {
    pub stage: LlamaStage,
    pub detail: String,
    pub received: u64,
    pub total: u64,
}

impl LlamaProgress {
    /// A progress report for `stage` with no byte counts.
    #[must_use]
    pub fn simple(stage: LlamaStage, detail: impl Into<String>) -> Self {
        Self {
            stage,
            detail: detail.into(),
            received: 0,
            total: 0,
        }
    }

    /// A "this is ready" report (the ready stage, no byte counts).
    #[must_use]
    pub fn ready(detail: impl Into<String>) -> Self {
        Self::simple(LlamaStage::Ready, detail)
    }
}

/// The result of a resumable model download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    /// The final GGUF exists and has the pinned size.
    Installed(PathBuf),
    /// The caller cancelled; the `.part` file is kept for the next attempt.
    Cancelled,
}

/// Whether a model is fully installed. A partial `.part` never counts.
#[must_use]
pub fn model_installed(paths: &LlamaPaths, candidate: &CuratedModel) -> bool {
    fs::metadata(paths.model_path(candidate))
        .is_ok_and(|meta| meta.is_file() && meta.len() == candidate.download_bytes)
}

/// Every file in the models directory — the complete GGUFs *and* the
/// resumable `.part` downloads of interrupted transfers — sorted for a
/// deterministic walk. A directory that was never created is simply empty.
#[must_use]
pub fn cached_model_files(paths: &LlamaPaths) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(paths.models_dir()) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

/// The total size of the cached model files (0 when there is no cache).
#[must_use]
pub fn cached_model_bytes(paths: &LlamaPaths) -> u64 {
    cached_model_files(paths)
        .iter()
        .filter_map(|path| fs::metadata(path).ok())
        .map(|meta| meta.len())
        .sum()
}

/// Delete every cached model file, returning the bytes freed.
///
/// The whole cache is a build artifact Basher can always re-download, so this
/// is deliberately blunt: complete models and partial `.part` files alike are
/// removed (a stale `.part` is the usual reason a download will not resume).
/// A first failure stops the sweep and is reported with the path.
pub fn delete_cached_models(paths: &LlamaPaths) -> Result<u64, AppError> {
    let mut freed = 0u64;
    for path in cached_model_files(paths) {
        let size = fs::metadata(&path).map_or(0, |meta| meta.len());
        fs::remove_file(&path).map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "llamacpp-could-not-delete-err",
                &[
                    ("arg1", format!("{}", path.display())),
                    ("err", format!("{err}")),
                ],
            ))
        })?;
        freed += size;
    }
    Ok(freed)
}

/// Delete the user's whole local-model cache through the real paths: stop a
/// running managed server first (so no weights are unlinked out from under
/// it), then remove every cached file. `None` when no home directory resolves.
pub fn delete_all_cached_models() -> Result<u64, AppError> {
    let Some(sidecar) = LlamaSidecar::new() else {
        return Err(AppError::Sidecar(
            crate::i18n::t("llamacpp-no-home-directory-the-model-cache-cannot").to_owned(),
        ));
    };
    sidecar.terminate();
    delete_cached_models(&sidecar.paths)
}

/// The bytes in the real model cache (0 when no cache is resolvable).
#[must_use]
pub fn real_cached_model_bytes() -> u64 {
    LlamaPaths::default_dirs().map_or(0, |paths| cached_model_bytes(&paths))
}

/// The pure reuse decision: a healthy saved instance is reused only when it
/// runs the same model, the same requested context size, and the same binary
/// (whose id carries the release tag and the flavor, DC-062).
#[must_use]
pub fn should_reuse(
    healthy: bool,
    saved: &LlamaState,
    candidate: &CuratedModel,
    ctx_size: u64,
    binary: &str,
) -> bool {
    healthy && saved.model == candidate.id && saved.ctx_size == ctx_size && saved.binary == binary
}

/// The server arguments. Kept pure so tests can pin the contract: loopback
/// only, an explicit (requested) context, the 8-bit KV cache, a floor for
/// `--fit`, Jinja chat templates (required for tool calling), and no bundled
/// web UI.
#[must_use]
pub fn server_args(model_path: &Path, port: u16, ctx_size: u64) -> Vec<String> {
    vec![
        "--model".to_owned(),
        model_path.display().to_string(),
        "--host".to_owned(),
        "127.0.0.1".to_owned(),
        "--port".to_owned(),
        port.to_string(),
        "--ctx-size".to_owned(),
        ctx_size.to_string(),
        // `--fit` is on by default: llama.cpp caps the context to the free
        // device memory and `--fit-ctx` is the floor it must keep. The server
        // then reports the size it settled on, which `server_props` reads
        // back (DC-062). The 8-bit KV cache is what makes a long context
        // affordable on a consumer GPU.
        "--fit-ctx".to_owned(),
        FIT_CTX_FLOOR.to_string(),
        "-ctk".to_owned(),
        "q8_0".to_owned(),
        "-ctv".to_owned(),
        "q8_0".to_owned(),
        "--jinja".to_owned(),
        "--no-webui".to_owned(),
    ]
}

/// Manages the managed llama.cpp installation and server lifecycle.
#[derive(Debug, Clone)]
pub struct LlamaSidecar {
    paths: LlamaPaths,
}

impl LlamaSidecar {
    /// A manager with the real paths; `None` without a home/state directory.
    #[must_use]
    pub fn new() -> Option<Self> {
        Some(Self {
            paths: LlamaPaths::default_dirs()?,
        })
    }

    #[must_use]
    pub fn model_installed(&self, candidate: &CuratedModel) -> bool {
        model_installed(&self.paths, candidate)
    }

    /// Ensure a managed server is running for `candidate`, `ctx_size` and the
    /// detected backend `flavor`.
    pub fn ensure_running(
        &self,
        candidate: &CuratedModel,
        ctx_size: u64,
        flavor: Flavor,
    ) -> Result<LlamaInfo, AppError> {
        let report = |_: LlamaProgress| {};
        self.ensure_running_with_progress(candidate, ctx_size, flavor, &report)
    }

    /// Ensure a managed server is running, reporting download/start progress.
    pub fn ensure_running_with_progress(
        &self,
        candidate: &CuratedModel,
        ctx_size: u64,
        flavor: Flavor,
        report: &(dyn Fn(LlamaProgress) + Send + Sync),
    ) -> Result<LlamaInfo, AppError> {
        let result = self.ensure_running_inner(candidate, ctx_size, flavor, report);
        if let Err(err) = &result {
            report(LlamaProgress::simple(LlamaStage::Failed, err.to_string()));
        }
        result
    }

    fn ensure_running_inner(
        &self,
        candidate: &CuratedModel,
        ctx_size: u64,
        flavor: Flavor,
        report: &(dyn Fn(LlamaProgress) + Send + Sync),
    ) -> Result<LlamaInfo, AppError> {
        let _guard = llama_lock();

        let model_path = self.paths.model_path(candidate);
        if !model_installed(&self.paths, candidate) {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "llamacpp-the-local-model-is-not-installed-expected",
                &[
                    ("arg1", format!("{}", candidate.label)),
                    (
                        "arg2",
                        format!("{}", display_size(candidate.download_bytes)),
                    ),
                    ("arg3", format!("{}", model_path.display())),
                ],
            )));
        }

        let binary = resolve_binary(&self.paths, flavor)?;
        let binary_id = binary_id(&binary, flavor);

        if let Some(saved) = load_state(&self.paths.state_file) {
            let healthy = pid_alive(saved.pid) && health_check(saved.port, REUSE_PROBE_TIMEOUT);
            if should_reuse(healthy, &saved, candidate, ctx_size, &binary_id) {
                // The reused instance may be adopted (reparented to launchd
                // after a previous Basher died) — record it so the RAM badge
                // counts it (card 160).
                crate::hud::ram::register_managed("llama", saved.pid);
                // The served context comes from the server itself: `--fit` may
                // have capped it below what we asked for (DC-062).
                let effective = server_props(saved.port)
                    .and_then(|props| props.n_ctx)
                    .unwrap_or(saved.ctx_size);
                report(LlamaProgress::simple(
                    LlamaStage::Ready,
                    crate::i18n::ta(
                        "llamacpp-reusing-the-local-model-on-port",
                        &[("arg1", format!("{}", saved.port))],
                    ),
                ));
                return Ok(LlamaInfo {
                    pid: saved.pid,
                    port: saved.port,
                    model: saved.model,
                    ctx_size: effective,
                    flavor: flavor.key().to_owned(),
                    started: false,
                });
            }
            stop_saved(&self.paths, Some(saved));
        }

        report(LlamaProgress::simple(
            LlamaStage::Starting,
            crate::i18n::t("llamacpp-starting-the-local-model"),
        ));
        let port = free_port()?;
        let args = server_args(&model_path, port, ctx_size);

        let (stdout, stderr) = match open_log_file(&self.paths.log_file) {
            Some(file) => (
                std::process::Stdio::from(file.try_clone()?),
                std::process::Stdio::from(file),
            ),
            None => (std::process::Stdio::null(), std::process::Stdio::null()),
        };
        let mut command = std::process::Command::new(&binary);
        command
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Its own process group so SIGTERM reaches any worker threads that
            // llama.cpp starts as child processes.
            command.process_group(0);
        }
        let child = command.spawn().map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "llamacpp-failed-to-start-see-err",
                &[
                    ("arg1", format!("{}", binary.display())),
                    ("arg2", format!("{}", self.paths.log_file.display())),
                    ("err", format!("{err}")),
                ],
            ))
        })?;
        let pid = child.id();
        // Dropping `Child` intentionally detaches the server; Basher stops it
        // via the state file on exit.

        let state = LlamaState {
            pid,
            port,
            model: candidate.id.to_owned(),
            ctx_size,
            binary: binary_id,
            flavor: flavor.key().to_owned(),
            started_at: chrono::Utc::now().to_rfc3339(),
        };
        save_state(&self.paths.state_file, &state)?;

        let deadline = Instant::now() + STARTUP_TIMEOUT;
        loop {
            if health_check(port, HEALTH_PROBE_TIMEOUT) {
                break;
            }
            if !pid_alive(pid) {
                let _ = fs::remove_file(&self.paths.state_file);
                return Err(AppError::Sidecar(crate::i18n::ta(
                    "llamacpp-the-local-model-exited-during-startup-see",
                    &[("arg1", format!("{}", self.paths.log_file.display()))],
                )));
            }
            if Instant::now() >= deadline {
                stop_saved(&self.paths, Some(state));
                return Err(AppError::Sidecar(crate::i18n::ta(
                    "llamacpp-the-local-model-did-not-become-healthy",
                    &[
                        ("arg1", format!("{}", STARTUP_TIMEOUT.as_secs())),
                        ("arg2", format!("{}", self.paths.log_file.display())),
                    ],
                )));
            }
            std::thread::sleep(HEALTH_POLL_INTERVAL);
        }

        // The requested context is only a request: `--fit` caps it to the
        // free device memory, and the server's answer is the truth the client
        // accounts against (DC-062).
        let effective = server_props(port)
            .and_then(|props| props.n_ctx)
            .unwrap_or(ctx_size);
        if effective != ctx_size {
            report(LlamaProgress::simple(
                LlamaStage::Ready,
                crate::i18n::ta(
                    "llamacpp-the-device-fitted-the-context-to-effective",
                    &[("effective", format!("{effective}"))],
                ),
            ));
        }
        report(LlamaProgress::simple(
            LlamaStage::Ready,
            crate::i18n::ta(
                "llamacpp-local-model-ready-on-port-port",
                &[("port", format!("{port}"))],
            ),
        ));
        Ok(LlamaInfo {
            pid,
            port,
            model: candidate.id.to_owned(),
            ctx_size: effective,
            flavor: flavor.key().to_owned(),
            started: true,
        })
    }

    /// The saved instance without probing health (used to recover the port
    /// after a relaunch before the server is warm).
    #[must_use]
    pub fn recorded_instance(&self) -> Option<LlamaInfo> {
        load_state(&self.paths.state_file).map(|state| LlamaInfo {
            pid: state.pid,
            port: state.port,
            model: state.model,
            ctx_size: state.ctx_size,
            flavor: state.flavor,
            started: false,
        })
    }

    /// A saved instance that answers `/health` for the same model/context.
    #[must_use]
    pub fn healthy_instance(
        &self,
        candidate: &CuratedModel,
        ctx_size: u64,
        flavor: Flavor,
    ) -> Option<LlamaInfo> {
        let state = load_state(&self.paths.state_file)?;
        if !pid_alive(state.pid)
            || state.model != candidate.id
            || state.ctx_size != ctx_size
            || state.flavor != flavor.key()
            || !health_check(state.port, REUSE_PROBE_TIMEOUT)
        {
            return None;
        }
        Some(LlamaInfo {
            pid: state.pid,
            port: state.port,
            model: state.model,
            ctx_size: state.ctx_size,
            flavor: state.flavor,
            started: false,
        })
    }

    /// Stop the saved instance (if any) and remove the state file.
    pub fn terminate(&self) {
        let _guard = llama_lock();
        stop_saved(&self.paths, load_state(&self.paths.state_file));
    }
}

/// Download (or resume) a curated model. See [`LlamaSidecar::download_model`].
pub fn download_model(
    paths: &LlamaPaths,
    candidate: &CuratedModel,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(LlamaProgress),
) -> Result<DownloadOutcome, AppError> {
    let url = download_url(candidate);
    download_from_url(&url, paths, candidate, cancel, report)
}

/// The URL-parameterised core, so tests can point it at a local stub.
/// Download (or resume) a pinned file of a known size, reporting progress.
///
/// The one downloader behind both the curated GGUF models and the official
/// llama.cpp runtime archives (DC-062): the `.part` file survives a
/// cancellation, a `Range` request resumes an interrupted transfer, the exact
/// expected byte count is enforced, and a completed file is renamed into
/// place.
pub fn download_file(
    url: &str,
    final_path: &Path,
    bytes: u64,
    label: &str,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(LlamaProgress),
) -> Result<DownloadOutcome, AppError> {
    if fs::metadata(final_path).is_ok_and(|meta| meta.is_file() && meta.len() == bytes) {
        report(LlamaProgress {
            stage: LlamaStage::Downloading,
            detail: crate::i18n::ta(
                "llamacpp-label-is-already-installed",
                &[("label", format!("{label}"))],
            ),
            received: bytes,
            total: bytes,
        });
        return Ok(DownloadOutcome::Installed(final_path.to_path_buf()));
    }

    if let Some(parent) = final_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = part_path(final_path);
    let mut start = fs::metadata(&part).map_or(0, |meta| meta.len());
    if start > bytes {
        // A truncated or unrelated leftover cannot be resumed; start over.
        let _ = fs::remove_file(&part);
        start = 0;
    }

    if start == bytes {
        // A complete `.part` left by an interrupted final rename: promote it.
        fs::rename(&part, final_path)?;
        report(LlamaProgress {
            stage: LlamaStage::Downloading,
            detail: crate::i18n::ta("llamacpp-label-is-ready", &[("label", format!("{label}"))]),
            received: bytes,
            total: bytes,
        });
        return Ok(DownloadOutcome::Installed(final_path.to_path_buf()));
    }

    // Card 136 / DC-115: refuse before the first byte when the filesystem
    // cannot hold what is left of the transfer (a resumed `.part` already
    // occupies its bytes, so only the remainder is still needed). A preflight
    // only — the transfer's own failure paths below are unchanged, and a host
    // that cannot report its free space is never refused.
    crate::sidecar::disk::check(final_path, bytes.saturating_sub(start), label)?;

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .user_agent(concat!("basher/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|err| {
            AppError::Sidecar(crate::i18n::ta(
                "llamacpp-could-not-create-the-download-client-err",
                &[("err", format!("{err}"))],
            ))
        })?;
    let mut request = client.get(url);
    if start > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={start}-"));
    }
    let mut response = request.send().map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "llamacpp-could-not-reach-url-err",
            &[("url", format!("{url}")), ("err", format!("{err}"))],
        ))
    })?;

    let status = response.status();
    if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        return Err(AppError::Sidecar(crate::i18n::ta(
            "llamacpp-the-server-rejected-the-resume-range-for",
            &[
                ("label", format!("{label}")),
                ("arg1", format!("{}", part.display())),
            ],
        )));
    }
    if !status.is_success() {
        return Err(AppError::Sidecar(crate::i18n::ta(
            "llamacpp-the-download-of-label-failed-with-http",
            &[
                ("label", format!("{label}")),
                ("status", format!("{status}")),
                ("url", format!("{url}")),
            ],
        )));
    }

    let resumed = status == reqwest::StatusCode::PARTIAL_CONTENT;
    if start > 0 && !resumed && status.is_success() {
        // The server ignored `Range` and is sending the whole file.
        start = 0;
    }
    if let Some(remaining) = response.content_length() {
        let expected = bytes.saturating_sub(start);
        if remaining != expected {
            return Err(AppError::Sidecar(crate::i18n::ta(
                "llamacpp-label-has-an-unexpected-size-expected-expected",
                &[
                    ("label", format!("{label}")),
                    ("expected", format!("{expected}")),
                    ("remaining", format!("{remaining}")),
                    ("arg1", format!("{}", part.display())),
                ],
            )));
        }
    }

    let mut file = if resumed {
        fs::OpenOptions::new().append(true).open(&part)?
    } else {
        fs::File::create(&part)?
    };
    let mut received = start;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut last_report = Instant::now();
    report(LlamaProgress {
        stage: LlamaStage::Downloading,
        detail: crate::i18n::ta(
            "llamacpp-downloading-label",
            &[("label", format!("{label}"))],
        ),
        received,
        total: bytes,
    });
    loop {
        if cancel.load(Ordering::Relaxed) {
            file.sync_all()?;
            return Ok(DownloadOutcome::Cancelled);
        }
        let read = response.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])?;
        received += read as u64;
        if last_report.elapsed() >= Duration::from_millis(200) {
            report(LlamaProgress {
                stage: LlamaStage::Downloading,
                detail: crate::i18n::ta(
                    "llamacpp-downloading-label-2",
                    &[("label", format!("{label}"))],
                ),
                received,
                total: bytes,
            });
            last_report = Instant::now();
        }
    }
    file.sync_all()?;
    drop(file);

    if received != bytes {
        let _ = fs::remove_file(&part);
        return Err(AppError::Sidecar(crate::i18n::ta(
            "llamacpp-label-downloaded-received-bytes-expected-bytes-the",
            &[
                ("label", format!("{label}")),
                ("received", format!("{received}")),
                ("bytes", format!("{bytes}")),
            ],
        )));
    }
    fs::rename(&part, final_path)?;
    report(LlamaProgress {
        stage: LlamaStage::Downloading,
        detail: crate::i18n::ta(
            "llamacpp-label-is-ready-2",
            &[("label", format!("{label}"))],
        ),
        received: bytes,
        total: bytes,
    });
    Ok(DownloadOutcome::Installed(final_path.to_path_buf()))
}

/// The URL-parameterised core for a curated model, so tests can point it at a
/// local stub.
fn download_from_url(
    url: &str,
    paths: &LlamaPaths,
    candidate: &CuratedModel,
    cancel: &AtomicBool,
    report: &mut dyn FnMut(LlamaProgress),
) -> Result<DownloadOutcome, AppError> {
    download_file(
        url,
        &paths.model_path(candidate),
        candidate.download_bytes,
        candidate.label,
        cancel,
        report,
    )
}

fn part_path(final_path: &Path) -> PathBuf {
    let mut name = final_path.as_os_str().to_os_string();
    name.push(".part");
    PathBuf::from(name)
}

/// Resolve the server binary through the binary-source seam (DC-062): an
/// explicit override for development and tests, then the installed official
/// runtime for the decided flavor. There is deliberately no third option —
/// the owner's decision is "no fallback, no own build" — so a missing runtime
/// is a clear, actionable error.
pub fn resolve_binary(paths: &LlamaPaths, flavor: Flavor) -> Result<PathBuf, AppError> {
    if let Some(path) = std::env::var_os("BASHER_LLAMA_SERVER")
        .map(PathBuf::from)
        .filter(|path| usable_binary(path))
    {
        return Ok(path);
    }
    if let Some(runtime) = crate::sidecar::release::installed(paths, flavor) {
        return Ok(runtime.binary());
    }
    let pinned = crate::sidecar::release::asset(flavor);
    Err(AppError::Sidecar(crate::i18n::ta(
        "llamacpp-the-llama-cpp-runtime-is-not-installed",
        &[
            ("arg1", format!("{}", flavor.backend())),
            ("arg2", format!("{}", pinned.bytes / 1_000_000)),
            ("arg3", format!("{LLAMACPP_TAG}")),
        ],
    )))
}

fn usable_binary(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// The runtime's own version string (`llama-server --version`), for the
/// status rows. Best effort: `None` when the binary cannot be asked.
#[must_use]
pub fn server_version(binary: &Path) -> Option<String> {
    let output = crate::sidecar::run_capture_path(binary, &["--version"])?;
    output
        .lines()
        .map(str::trim)
        .find(|line| line.to_ascii_lowercase().contains("version"))
        .map(str::to_owned)
}

/// Identity used in the state file: the pinned release tag plus the flavor
/// and the binary's size. A different tag, flavor, or build restarts the
/// server instead of reusing a stale one (DC-062).
#[must_use]
pub fn binary_id(binary: &Path, flavor: Flavor) -> String {
    let name = binary
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("llama-server");
    format!(
        "{LLAMACPP_TAG}/{}/{name}:{}",
        flavor.key(),
        fs::metadata(binary).map_or(0, |meta| meta.len())
    )
}

/// What the server's `/props` reports: the context size it actually serves
/// after `--fit` capped it (DC-062).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerProps {
    /// The served context size, when the server named one.
    pub n_ctx: Option<u64>,
}

/// Ask a running server what it is serving. Best effort: `None` when the
/// request fails or the body does not parse.
#[must_use]
pub fn server_props(port: u16) -> Option<ServerProps> {
    let client = reqwest::blocking::Client::builder()
        .timeout(HEALTH_PROBE_TIMEOUT)
        .connect_timeout(std::time::Duration::from_millis(500))
        .build()
        .ok()?;
    let body = client
        .get(format!("http://127.0.0.1:{port}/props"))
        .send()
        .ok()?
        .text()
        .ok()?;
    Some(parse_props(&body))
}

/// Parse a `/props` body: `default_generation_settings.n_ctx` is the served
/// context. Pure, so the shape is pinned by a unit test.
#[must_use]
pub fn parse_props(body: &str) -> ServerProps {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return ServerProps::default();
    };
    let n_ctx = value
        .get("default_generation_settings")
        .and_then(|settings| settings.get("n_ctx"))
        .and_then(serde_json::Value::as_u64)
        .filter(|n| *n > 0);
    ServerProps { n_ctx }
}

fn stop_saved(paths: &LlamaPaths, saved: Option<LlamaState>) {
    crate::hud::ram::unregister_managed("llama");
    if let Some(state) = saved {
        if pid_alive(state.pid) {
            let _ = terminate_pid(state.pid);
            let deadline = Instant::now() + SHUTDOWN_GRACE;
            while pid_alive(state.pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            #[cfg(unix)]
            if pid_alive(state.pid) {
                // SIGTERM was ignored; do not leave a multi-gigabyte process
                // behind. The pid came from our own state file.
                unsafe {
                    libc::kill(state.pid as libc::c_int, libc::SIGKILL);
                }
            }
        }
    }
    let _ = fs::remove_file(&paths.state_file);
}

fn health_check(port: u16, timeout: Duration) -> bool {
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_millis(500))
        .build()
        .unwrap_or_default();
    client
        .get(format!("http://127.0.0.1:{port}/health"))
        .send()
        .is_ok_and(|response| response.status().is_success())
}

fn load_state(path: &Path) -> Option<LlamaState> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_state(path: &Path, state: &LlamaState) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state).map_err(|err| {
        AppError::Sidecar(crate::i18n::ta(
            "llamacpp-failed-to-serialize-llama-state-err",
            &[("err", format!("{err}"))],
        ))
    })?;
    fs::write(path, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "basher-llama-test-{}-{nanos}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn fake_model(size: u64) -> CuratedModel {
        CuratedModel {
            id: "fake",
            label: "Fake",
            repo: "fake/repo",
            file: "fake.gguf",
            download_bytes: size,
            ram_bytes_8k: 1,
            ctx_max: 131_072,
            vram_bytes_128k: 3_100_000_000,
            tool_calling: true,
            in_wizard: false,
        }
    }

    #[test]
    fn curated_models_are_unique_and_complete() {
        assert!(LLAMACPP_TAG.starts_with('b'));
        assert_eq!(crate::sidecar::release::COMMIT.len(), 40);
        assert_eq!(CURATED_MODELS.len(), 3);
        let mut ids = std::collections::HashSet::new();
        for candidate in &CURATED_MODELS {
            assert!(ids.insert(candidate.id), "duplicate id {}", candidate.id);
            assert!(candidate.download_bytes > 0);
            assert!(candidate.ram_bytes_8k >= candidate.download_bytes);
            assert!(candidate.tool_calling);
            assert!(candidate.file.ends_with(".gguf"));
            assert!(download_url(candidate).starts_with("https://huggingface.co/"));
        }
        assert_eq!(default_model().id, "gemma-4-e4b");
    }

    #[test]
    fn only_small_gemmas_are_in_the_wizard() {
        let ids: Vec<_> = wizard_models().map(|candidate| candidate.id).collect();
        assert_eq!(ids, vec!["gemma-4-e2b", "gemma-4-e4b"]);
    }

    #[test]
    fn model_lookup_by_id() {
        assert_eq!(model("gemma-4-e2b").map(|m| m.id), Some("gemma-4-e2b"));
        assert!(model("missing").is_none());
    }

    #[test]
    fn download_url_pins_the_hugging_face_file() {
        let candidate = model("gemma-4-e4b").expect("model");
        assert_eq!(
            download_url(candidate),
            "https://huggingface.co/unsloth/gemma-4-E4B-it-qat-GGUF/resolve/main/gemma-4-E4B-it-qat-UD-Q4_K_XL.gguf"
        );
    }

    #[test]
    fn server_args_are_loopback_only_and_enable_tool_calling() {
        let args = server_args(Path::new("/tmp/model.gguf"), 41234, 8192);
        assert_eq!(args[0], "--model");
        assert_eq!(args[2], "--host");
        assert_eq!(args[3], "127.0.0.1");
        assert_eq!(args[4], "--port");
        assert_eq!(args[5], "41234");
        assert_eq!(args[6], "--ctx-size");
        assert_eq!(args[7], "8192");
        // DC-062: the 8-bit KV cache and the `--fit` floor.
        assert!(args.contains(&"-ctk".to_owned()));
        assert!(args.contains(&"-ctv".to_owned()));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "-ctk" && pair[1] == "q8_0"));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "-ctv" && pair[1] == "q8_0"));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--fit-ctx" && pair[1] == FIT_CTX_FLOOR.to_string()));
        assert!(args.contains(&"--jinja".to_owned()));
        assert!(args.contains(&"--no-webui".to_owned()));
    }

    #[test]
    fn props_parse_the_served_context() {
        let props =
            parse_props(r#"{"default_generation_settings":{"n_ctx":131072},"total_slots":1}"#);
        assert_eq!(props.n_ctx, Some(131_072));
        // A body without the field, or noise, is not fatal.
        assert_eq!(parse_props("{}").n_ctx, None);
        assert_eq!(parse_props("not json").n_ctx, None);
        assert_eq!(
            parse_props(r#"{"default_generation_settings":{"n_ctx":0}}"#).n_ctx,
            None
        );
    }

    #[test]
    fn reuse_requires_model_context_and_binary_to_match() {
        let saved = LlamaState {
            pid: 1,
            port: 2,
            model: "gemma-4-e4b".to_owned(),
            ctx_size: 8192,
            binary: "abc".to_owned(),
            flavor: "metal-arm64".to_owned(),
            started_at: "now".to_owned(),
        };
        let candidate = model("gemma-4-e4b").expect("model");
        assert!(should_reuse(true, &saved, candidate, 8192, "abc"));
        assert!(!should_reuse(false, &saved, candidate, 8192, "abc"));
        assert!(!should_reuse(true, &saved, candidate, 4096, "abc"));
        assert!(!should_reuse(true, &saved, candidate, 8192, "other"));
        let other = model("gemma-4-e2b").expect("model");
        assert!(!should_reuse(true, &saved, other, 8192, "abc"));
    }

    #[test]
    fn state_round_trips_and_corruption_is_not_fatal() {
        let dir = temp_dir("state");
        let paths = LlamaPaths::for_root(dir.clone());
        let state = LlamaState {
            pid: 42,
            port: 1234,
            model: "gemma-4-e4b".to_owned(),
            ctx_size: DEFAULT_CONTEXT_SIZE,
            binary: "abc".to_owned(),
            flavor: "vulkan-x64".to_owned(),
            started_at: "now".to_owned(),
        };
        save_state(&paths.state_file, &state).expect("save");
        assert_eq!(load_state(&paths.state_file), Some(state));
        std::fs::write(&paths.state_file, "not json").expect("write");
        assert!(load_state(&paths.state_file).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn model_installed_requires_the_exact_pinned_size() {
        let dir = temp_dir("installed");
        let paths = LlamaPaths::for_root(dir.clone());
        let candidate = fake_model(5);
        std::fs::create_dir_all(paths.models_dir()).expect("models");
        std::fs::write(paths.model_path(&candidate), b"12345").expect("write");
        assert!(model_installed(&paths, &candidate));
        std::fs::write(paths.model_path(&candidate), b"1234").expect("write");
        assert!(!model_installed(&paths, &candidate));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_partial_download_never_counts_as_installed() {
        let dir = temp_dir("partial");
        let paths = LlamaPaths::for_root(dir.clone());
        let candidate = fake_model(5);
        std::fs::create_dir_all(paths.models_dir()).expect("models");
        std::fs::write(part_path(&paths.model_path(&candidate)), b"12").expect("write part");
        assert!(!model_installed(&paths, &candidate));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Task 094: the cache size counts complete models and stale `.part`
    /// downloads alike, and a directory that was never created is empty.
    #[test]
    fn cached_model_bytes_sums_models_and_parts() {
        let dir = temp_dir("cache-bytes");
        let paths = LlamaPaths::for_root(dir.clone());
        // No cache directory yet: nothing cached, no error.
        assert_eq!(cached_model_bytes(&paths), 0);
        assert!(cached_model_files(&paths).is_empty());
        let candidate = fake_model(5);
        std::fs::create_dir_all(paths.models_dir()).expect("models");
        std::fs::write(paths.model_path(&candidate), b"12345").expect("model");
        std::fs::write(part_path(&paths.model_path(&candidate)), b"123").expect("part");
        assert_eq!(cached_model_bytes(&paths), 8);
        assert_eq!(cached_model_files(&paths).len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Task 094: deleting clears both the complete models and the partial
    /// downloads, reports the freed bytes, and is a no-op on an empty cache.
    #[test]
    fn delete_cached_models_removes_every_file() {
        let dir = temp_dir("cache-delete");
        let paths = LlamaPaths::for_root(dir.clone());
        // An empty (missing) cache frees nothing and does not error.
        assert_eq!(delete_cached_models(&paths).expect("empty delete"), 0);
        let candidate = fake_model(5);
        std::fs::create_dir_all(paths.models_dir()).expect("models");
        std::fs::write(paths.model_path(&candidate), b"12345").expect("model");
        std::fs::write(part_path(&paths.model_path(&candidate)), b"123").expect("part");
        assert_eq!(delete_cached_models(&paths).expect("delete"), 8);
        assert_eq!(cached_model_bytes(&paths), 0);
        assert!(!paths.model_path(&candidate).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A one-request HTTP stub that serves `body`, honouring `Range`.
    fn range_stub(body: &'static [u8]) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let Ok(read) = stream.read(&mut chunk) else {
                    return;
                };
                if read == 0 {
                    return;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let text = String::from_utf8_lossy(&request);
            let start = text
                .lines()
                .find_map(|line| {
                    line.strip_prefix("range: bytes=")
                        .or_else(|| line.strip_prefix("Range: bytes="))
                })
                .and_then(|value| value.trim_end_matches('-').parse::<usize>().ok())
                .unwrap_or(0);
            let slice = &body[start.min(body.len())..];
            let status = if start > 0 {
                "206 Partial Content"
            } else {
                "200 OK"
            };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                slice.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(slice);
        });
        port
    }

    fn download_stub(
        port: u16,
        directory: &Path,
        body_len: u64,
        prefill: Option<&[u8]>,
        cancel: &AtomicBool,
    ) -> (Result<DownloadOutcome, AppError>, LlamaPaths, CuratedModel) {
        let paths = LlamaPaths::for_root(directory.to_path_buf());
        let candidate = fake_model(body_len);
        std::fs::create_dir_all(paths.models_dir()).expect("models");
        if let Some(prefill) = prefill {
            std::fs::write(part_path(&paths.model_path(&candidate)), prefill).expect("part");
        }
        let mut reports = Vec::new();
        let result = download_from_url(
            &format!("http://127.0.0.1:{port}/model.gguf"),
            &paths,
            &candidate,
            cancel,
            &mut |progress| reports.push(progress),
        );
        (result, paths, candidate)
    }

    #[test]
    fn download_resumes_from_a_part_file() {
        let dir = temp_dir("resume");
        let port = range_stub(b"0123456789");
        let cancel = AtomicBool::new(false);
        let (result, paths, candidate) = download_stub(port, &dir, 10, Some(b"0123"), &cancel);
        assert_eq!(
            result.expect("download"),
            DownloadOutcome::Installed(paths.model_path(&candidate))
        );
        assert_eq!(
            std::fs::read(paths.model_path(&candidate)).expect("read"),
            b"0123456789"
        );
        assert!(!part_path(&paths.model_path(&candidate)).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn download_cancellation_keeps_the_part_file() {
        let dir = temp_dir("cancel");
        let port = range_stub(b"0123456789");
        let cancel = AtomicBool::new(true);
        let (result, paths, candidate) = download_stub(port, &dir, 10, None, &cancel);
        assert_eq!(result.expect("cancel"), DownloadOutcome::Cancelled);
        assert!(!paths.model_path(&candidate).exists());
        assert!(part_path(&paths.model_path(&candidate)).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn download_rejects_a_size_mismatch() {
        let dir = temp_dir("mismatch");
        let port = range_stub(b"0123456789");
        let cancel = AtomicBool::new(false);
        let (result, paths, candidate) = download_stub(port, &dir, 9, None, &cancel);
        assert!(result.is_err());
        assert!(!paths.model_path(&candidate).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn startup_timeout_is_300_seconds() {
        assert_eq!(STARTUP_TIMEOUT, Duration::from_secs(300));
    }

    /// Opt-in real end-to-end: download (or stage) a curated GGUF, start the
    /// managed server, and complete a chat request through the OpenAI API.
    ///
    /// `cargo test sidecar::llamacpp::tests::real_end_to_end -- --ignored`.
    /// Set `BASHER_LLAMA_TEST_GGUF` to an existing GGUF to skip the download.
    #[test]
    #[ignore = "downloads a multi-gigabyte GGUF and starts a real server"]
    fn real_end_to_end_with_a_curated_model() {
        let paths = LlamaPaths::default_dirs().expect("real paths");
        let candidate = model("gemma-4-e2b").expect("model");
        if !model_installed(&paths, candidate) {
            if let Some(source) = std::env::var_os("BASHER_LLAMA_TEST_GGUF") {
                let source = PathBuf::from(source);
                fs::create_dir_all(paths.models_dir()).expect("models dir");
                let destination = paths.model_path(candidate);
                let staged = fs::hard_link(&source, &destination)
                    .or_else(|_| fs::copy(&source, &destination).map(|_| ()));
                staged.expect("stage the GGUF");
            } else {
                let cancel = AtomicBool::new(false);
                let mut report = |progress: LlamaProgress| {
                    if let Some(percent) = progress
                        .received
                        .saturating_mul(100)
                        .checked_div(progress.total)
                    {
                        eprintln!("{}: {percent}%", candidate.label);
                    }
                };
                download_model(&paths, candidate, &cancel, &mut report).expect("download");
            }
        }
        let sidecar = LlamaSidecar::new().expect("sidecar");
        let info = sidecar
            .ensure_running(
                candidate,
                DEFAULT_CONTEXT_SIZE,
                crate::sidecar::gpu::detect().flavor,
            )
            .expect("start the server");
        assert!(health_check(info.port, Duration::from_secs(2)));
        // A loaded CPU host can take minutes for a prompt; never let the
        // client's default budget decide the test.
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(600))
            .build()
            .expect("client");
        let response = client
            .post(format!(
                "http://127.0.0.1:{}/v1/chat/completions",
                info.port
            ))
            .json(&serde_json::json!({
                "model": "local",
                "messages": [{"role": "user", "content": "Hi"}],
                "max_tokens": 8
            }))
            .send()
            .expect("chat request");
        assert!(response.status().is_success());
        sidecar.terminate();
        assert!(!paths.state_file.exists());
    }
}
