//! Localization seam (task 078, DC-066).
//!
//! One process-wide current language behind accessors, modelled on
//! [`crate::theme`]: the settings panel stores `ui.language` and the app calls
//! [`set_by_name`] at startup and after a Save; every lookup reads the current
//! [`LanguageIdentifier`] explicitly, so there is no thread-local state — the
//! agent, ghost, probe and journal threads all see the same language.
//!
//! The catalogues (`locales/{core.ftl,en/*.ftl,sv/*.ftl}`) are embedded into
//! the binary at compile time by [`static_loader!`] — nothing is read from disk
//! at run time, so the self-contained static artifact (DC-034) is unchanged.
//! English is the fallback language; DC-007 governs the *development* language
//! and is not a constraint on user-facing copy.
//!
//! The resolution and lookup logic is pure ([`resolve_index`], [`lookup_in`]),
//! so tests never have to mutate the process-wide language — which keeps the
//! rest of the suite deterministic under parallel execution (the default is
//! English, and only [`set_by_name`] changes it).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};

use fluent_templates::{langid, static_loader, LanguageIdentifier, Loader};

// The embedded catalogues (`locales/`), English as the fallback language.
static_loader! {
    static LOCALES = {
        locales: "./locales",
        fallback_language: "en",
        core_locales: "./locales/core.ftl",
        // TUI text: drop Fluent's Unicode isolating marks around arguments.
        customise: |bundle| bundle.set_use_isolating(false),
    };
}

/// English: the fallback language, and index 0 of [`LANGS`].
const EN: LanguageIdentifier = langid!("en");
/// Swedish: index 1 of [`LANGS`].
const SV: LanguageIdentifier = langid!("sv");

/// The supported languages as `(index, config name, identifier)`, in index
/// order. Adding a language is one row here plus its `locales/<code>/` folder.
const LANGS: [(u8, &str, &LanguageIdentifier); 2] = [(0, "en", &EN), (1, "sv", &SV)];

/// The active language index (a relaxed atomic, like `theme`'s index).
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Activate a language by its `ui.language` value.
pub fn set_by_name(name: &str) {
    CURRENT.store(resolve_index(name), Ordering::Relaxed);
}

/// Resolve a `ui.language` word to a [`LANGS`] index (pure).
///
/// `"auto"` (or empty/unknown) resolves from the system locale via
/// `sys-locale`, falling back to English; `"en"`/`"sv"` select directly; any
/// other value resolves to English (tolerant, like `de_splash`).
fn resolve_index(name: &str) -> u8 {
    match name.trim().to_ascii_lowercase().as_str() {
        "auto" | "" => detect_index(),
        "sv" | "svenska" | "swedish" => 1,
        _ => 0,
    }
}

/// The language index the system locale asks for (English when unknown).
fn detect_index() -> u8 {
    match sys_locale::get_locale() {
        Some(raw) if raw.to_ascii_lowercase().starts_with("sv") => 1,
        _ => 0,
    }
}

/// The active language identifier.
#[must_use]
pub fn current() -> &'static LanguageIdentifier {
    LANGS[CURRENT.load(Ordering::Relaxed) as usize].2
}

/// The active language's config name (`"en"` / `"sv"`).
#[must_use]
pub fn name() -> &'static str {
    LANGS[CURRENT.load(Ordering::Relaxed) as usize].1
}

/// Translate `key` in the current language.
#[must_use]
pub fn t(key: &str) -> String {
    lookup_in(current(), key)
}

/// Translate `key` with Fluent arguments in the current language, e.g.
/// `ta("settings-port", &[("port", port.to_string())])`.
#[must_use]
pub fn ta(key: &str, args: &[(&'static str, String)]) -> String {
    lookup_args_in(current(), key, args)
}

/// A supported language's name as it appears in a system prompt: the English
/// name plus its endonym, so the model has both spellings. Adding a language is
/// one row here — the same edit [`LANGS`] documents.
const LANG_NAMES: [(u8, &str); 2] = [(0, "English (English)"), (1, "Swedish (svenska)")];

/// The display name of the language a `ui.language` value resolves to, or
/// `None` when it resolves to English — the default, which carries no language
/// sentence at all (so an English prompt stays byte-identical to one written
/// before the sentence existed). Pure; `auto` resolves through the same
/// [`detect_index`] seam the setting itself uses.
#[must_use]
pub fn prompt_language_name(setting: &str) -> Option<&'static str> {
    let index = resolve_index(setting);
    if index == 0 {
        return None;
    }
    LANG_NAMES
        .iter()
        .find(|(i, _)| *i == index)
        .map(|(_, name)| *name)
}

/// The one-sentence language instruction (DC-100): the model answers in the
/// interface language from its first word, and follows the user afterwards.
/// The instruction itself stays English — the behavioural contract does not
/// translate; only the language it names changes.
#[must_use]
pub fn language_sentence(name: &str) -> String {
    format!(
        "Answer in {name}. Switch to another language only when the user writes to you \
         in that language or asks you to. Never translate code, commands, paths or \
         identifiers."
    )
}

/// The language sentence for a `ui.language` value, or `None` for English.
#[must_use]
pub fn prompt_language_line(setting: &str) -> Option<String> {
    prompt_language_name(setting).map(language_sentence)
}

/// Look up `key` for an explicit language, falling back to English and then to
/// the key text itself — never panicking, and never surfacing
/// `fluent-templates`' "Unknown localization key" debug string. Pure.
fn lookup_in(lang: &LanguageIdentifier, key: &str) -> String {
    LOCALES
        .try_lookup(lang, key)
        .or_else(|| LOCALES.try_lookup(&EN, key))
        .unwrap_or_else(|| key.to_owned())
}

/// The argument form of [`lookup_in`]. Pure.
fn lookup_args_in(lang: &LanguageIdentifier, key: &str, args: &[(&'static str, String)]) -> String {
    let map: HashMap<Cow<'static, str>, _> = args
        .iter()
        .map(|(k, v)| (Cow::Borrowed(*k), v.as_str().into()))
        .collect();
    LOCALES
        .try_lookup_with_args(lang, key, &map)
        .or_else(|| LOCALES.try_lookup_with_args(&EN, key, &map))
        .unwrap_or_else(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    // These tests never call `set_by_name`: the resolution and lookup logic is
    // pure, so the process-wide language stays at its English default and the
    // rest of the suite (which asserts English UI strings) is deterministic.

    #[test]
    fn resolution_selects_by_name_and_defaults_to_english() {
        assert_eq!(resolve_index("en"), 0);
        assert_eq!(resolve_index("EN"), 0);
        assert_eq!(resolve_index("sv"), 1);
        assert_eq!(resolve_index("Svenska"), 1);
        // Unknown / garbage / empty → English.
        assert_eq!(resolve_index("nonsense"), 0);
        assert_eq!(resolve_index(""), 0);
    }

    #[test]
    fn a_keyed_string_resolves() {
        assert_eq!(lookup_in(&EN, "app-name"), "Basher");
    }

    #[test]
    fn a_missing_key_returns_the_key_and_never_panics() {
        assert_eq!(lookup_in(&EN, "does-not-exist"), "does-not-exist");
    }

    #[test]
    fn the_swedish_catalogue_resolves() {
        assert_eq!(lookup_in(&SV, "yes"), "Ja");
    }

    /// The English-fallback guarantee: a language Basher does not ship (`de`)
    /// finds no catalogue, so its lookup renders the English string rather than
    /// the key. With `en`/`sv` at full key parity, an *unshipped* language is
    /// what simulates a missing translation; catalogue drift is caught by
    /// `scripts/i18n_check.py` and the parity test.
    #[test]
    fn a_language_without_the_catalogue_falls_back_to_english() {
        let de = langid!("de");
        assert_eq!(lookup_in(&de, "yes"), "Yes");
    }

    /// The language sentence (DC-100): named for `sv`, absent for English and
    /// for a language the table does not know — which is what keeps the default
    /// prompt byte-identical.
    #[test]
    fn the_language_sentence_is_named_only_for_a_non_english_language() {
        assert_eq!(prompt_language_name("en"), None);
        assert_eq!(prompt_language_name("nonsense"), None);
        assert_eq!(prompt_language_name("sv"), Some("Swedish (svenska)"));
        assert_eq!(prompt_language_line("en"), None);
        let line = prompt_language_line("sv").expect("Swedish sentence");
        assert!(line.starts_with("Answer in Swedish (svenska)."), "{line}");
        assert!(line.ends_with("identifiers."), "{line}");
        // The contract stays English: only the language it names changes.
        assert!(!line.contains("Svara"), "{line}");
    }

    /// Card 124's catalogue is really translated: a sample of keys that exist
    /// only in the app surface must differ from English, so a Swedish file that
    /// was silently copied from English cannot pass (the parity check compares
    /// key sets and placeholders, never values).
    #[test]
    fn the_app_catalogue_is_swedish() {
        for key in [
            "strip-auto-runs-without-asking-go-off",
            "strip-afk-read-only-auto-run-writes-need",
            "app-truncated",
            "app-ai-active",
            "strip-approval-waiting-y-n",
        ] {
            let sv = lookup_in(&SV, key);
            assert_ne!(sv, lookup_in(&EN, key), "{key} is still English");
            assert_ne!(sv, key, "{key} did not resolve");
        }
        // The plural arms are Swedish on both sides of the select.
        let one = lookup_args_in(
            &SV,
            "app-turns-turn",
            &[("turns", "1".to_owned()), ("arg1", String::new())],
        );
        let many = lookup_args_in(
            &SV,
            "app-turns-turn",
            &[("turns", "3".to_owned()), ("arg1", "s".to_owned())],
        );
        assert_eq!(one, "1 tur");
        assert_eq!(many, "3 turer");
    }

    /// The default active language is English, and `name()` reports it.
    #[test]
    fn the_default_active_language_is_english() {
        assert_eq!(name(), "en");
        assert_eq!(t("app-name"), "Basher");
    }
}
