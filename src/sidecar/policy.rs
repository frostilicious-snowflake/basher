//! The model and context policy for the native runtime (card 074, DC-063).
//!
//! The owner's decision is "preselect model AND context size from the detected
//! VRAM, no opt-in, reasonable defaults but don't be stingy". The arithmetic
//! is bottom-up: the curated weights plus the 8-bit KV cache's cost at 128k
//! (≈0.5 GB for Gemma 4 E2B, ≈1.0 GB for E4B; see
//! `plans/073-native-runtime.md`), and a margin for the graph, the compute
//! buffers and the display.
//!
//! Known VRAM therefore buys a model, and the *requested* context is always
//! the model's maximum (capped at 128k): llama.cpp's `--fit` lowers it to
//! whatever the device really has room for, above `--fit-ctx`, and the server
//! reports the size it settled on. A small GPU is a note, not a refusal —
//! it never turns into "pick a backend yourself".

use super::llamacpp::{CuratedModel, DEFAULT_CONTEXT_SIZE};

/// Never request more than 128k: past that the KV cache and the sampling cost
/// grow without a matching gain for an assistant that reads a terminal.
pub const CONTEXT_CAP: u64 = 131_072;

/// The CPU build's ceiling: a CPU can hold a 128k q8_0 cache, but it cannot
/// generate at a usable speed from it.
pub const CPU_CONTEXT_CAP: u64 = 32_768;

const GB: u64 = 1_000_000_000;

/// What the policy picked, and why (the wizard and `:settings` show all of
/// it: the owner's item 5 is "show what is actually running").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub model_id: &'static str,
    /// The context size to *request* (`--fit` may lower it).
    pub ctx: u64,
    /// `false` when the detected VRAM is below the chosen model's comfortable
    /// budget: the model still runs, with a context llama.cpp fits to the
    /// device.
    pub fits: bool,
    /// One line explaining the choice, ready for the UI.
    pub note: String,
}

/// Pick the model and the requested context for `vram_bytes` (`None` = no GPU,
/// the CPU build).
///
/// The rule is the largest model in the caller's list whose 128k GPU budget
/// fits the detected VRAM. `models` is what the caller can offer (the wizard
/// lists the two Gemmas, `:settings` lists all three), so the same policy
/// serves both without naming a model the caller does not have. When nothing
/// fits — a small GPU, or a machine with no dedicated memory — the smallest
/// model is chosen with `fits = false`: it still runs, and llama.cpp's `--fit`
/// lowers the context to what the device has room for.
#[must_use]
pub fn choose(vram_bytes: Option<u64>, models: &[CuratedModel]) -> Choice {
    let mut ordered: Vec<&CuratedModel> = models.iter().collect();
    ordered.sort_by_key(|model| model.vram_bytes_128k);
    let Some(smallest) = ordered.first().copied() else {
        // An empty list: nothing to pick. The callers' lists are never empty
        // (the curated models are a constant), but the policy must not panic.
        return Choice {
            model_id: "",
            ctx: DEFAULT_CONTEXT_SIZE,
            fits: false,
            note: crate::i18n::t("policy-no-model-is-available-to-run-locally").to_owned(),
        };
    };

    let (model, fits, note) = match vram_bytes {
        Some(vram) => match ordered
            .iter()
            .rev()
            .find(|model| model.vram_bytes_128k <= vram)
        {
            Some(model) => (
                *model,
                true,
                crate::i18n::ta(
                    "policy-gb-of-gpu-memory-fits-at-128k",
                    &[
                        ("arg1", format!("{}", gb(vram))),
                        ("arg2", format!("{}", model.label)),
                    ],
                ),
            ),
            None => (
                smallest,
                false,
                crate::i18n::ta(
                    "policy-gb-of-gpu-memory-is-below-what",
                    &[
                        ("arg1", format!("{}", gb(vram))),
                        ("arg2", format!("{}", smallest.label)),
                        ("arg3", format!("{}", gb(smallest.vram_bytes_128k))),
                    ],
                ),
            ),
        },
        None => (
            smallest,
            true,
            crate::i18n::ta(
                "policy-no-gpu-the-cpu-build-runs",
                &[("arg1", format!("{}", smallest.label))],
            ),
        ),
    };

    let cap = if vram_bytes.is_none() {
        CPU_CONTEXT_CAP
    } else {
        CONTEXT_CAP
    };
    let ctx = model.ctx_max.min(cap).max(DEFAULT_CONTEXT_SIZE);
    Choice {
        model_id: model.id,
        ctx,
        fits,
        note,
    }
}

/// A VRAM figure as a short decimal string ("12.3"), for the copy.
fn gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / GB as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::llamacpp::CURATED_MODELS;

    #[test]
    fn more_vram_buys_a_bigger_model() {
        assert_eq!(
            choose(Some(16 * GB), &CURATED_MODELS).model_id,
            "qwen3.5-9b-fable"
        );
        assert_eq!(
            choose(Some(8 * GB), &CURATED_MODELS).model_id,
            "gemma-4-e4b"
        );
        assert_eq!(
            choose(Some(4 * GB), &CURATED_MODELS).model_id,
            "gemma-4-e2b"
        );
    }

    #[test]
    fn the_requested_context_is_the_model_maximum_capped_at_128k() {
        let choice = choose(Some(16 * GB), &CURATED_MODELS);
        assert_eq!(choice.ctx, CONTEXT_CAP);
        assert!(choice.fits);
        assert!(choice.note.contains("GPU memory"));
        assert!(choice.note.contains("128k"));
    }

    #[test]
    fn a_tight_gpu_still_gets_the_small_model_with_a_note() {
        let choice = choose(Some(2 * GB), &CURATED_MODELS);
        assert_eq!(choice.model_id, "gemma-4-e2b");
        assert!(!choice.fits);
        assert!(choice.note.contains("below what"));
        // The request stays generous: `--fit` decides what really fits.
        assert_eq!(choice.ctx, CONTEXT_CAP);
    }

    #[test]
    fn no_gpu_means_the_cpu_build_and_a_modest_context() {
        let choice = choose(None, &CURATED_MODELS);
        assert_eq!(choice.model_id, "gemma-4-e2b");
        assert_eq!(choice.ctx, CPU_CONTEXT_CAP);
        assert!(choice.note.contains("CPU"));
    }

    #[test]
    fn a_short_model_list_degrades_to_the_smallest() {
        // The wizard's list is the two Gemmas: a big GPU picks E4B, not Qwen.
        let wizard: Vec<CuratedModel> = CURATED_MODELS
            .iter()
            .copied()
            .filter(|model| model.in_wizard)
            .collect();
        let choice = choose(Some(16 * GB), &wizard);
        assert_eq!(choice.model_id, "gemma-4-e4b");
        assert!(
            wizard.iter().any(|model| model.id == choice.model_id),
            "the policy never names a model its caller does not offer"
        );
        assert_eq!(choose(Some(16 * GB), &[]).model_id, "");
        // Nothing fits: the smallest is chosen, with the honest flag.
        let tight = choose(Some(1 * GB), &wizard);
        assert_eq!(tight.model_id, "gemma-4-e2b");
        assert!(!tight.fits);
    }

    #[test]
    fn a_model_with_a_small_max_is_never_overshot() {
        let mut models = CURATED_MODELS;
        // The 9B has a small maximum: the request follows the model, not the cap.
        models[2].ctx_max = 8_192;
        let choice = choose(Some(16 * GB), &models);
        assert_eq!(choice.model_id, "qwen3.5-9b-fable");
        assert_eq!(choice.ctx, 8_192);
    }
}
