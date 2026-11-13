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
//! A miss returns the key text and never panics (CONVENTIONS: no `unwrap`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};

use fluent_templates::{langid, static_loader, LanguageIdentifier, Loader};

/// The embedded catalogues (`locales/`), English as the fallback language.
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
///
/// `"auto"` (or empty/unknown) resolves from the system locale via
/// `sys-locale`, falling back to English; `"en"`/`"sv"` select directly. An
/// unknown value resolves to English (tolerant, like `de_splash`).
pub fn set_by_name(name: &str) {
    let index = match name.trim().to_ascii_lowercase().as_str() {
        "auto" | "" => detect_index(),
        "sv" | "svenska" | "swedish" => 1,
        _ => 0,
    };
    CURRENT.store(index, Ordering::Relaxed);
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
///
/// Falls back to English, then to the key text itself; it never panics and
/// never surfaces `fluent-templates`' "Unknown localization key" debug string.
#[must_use]
pub fn t(key: &str) -> String {
    LOCALES
        .try_lookup(current(), key)
        .or_else(|| LOCALES.try_lookup(&EN, key))
        .unwrap_or_else(|| key.to_owned())
}

/// Translate `key` with Fluent arguments, e.g.
/// `ta("settings.port", &[("port", port.to_string())])`. Same English/key
/// fallback as [`t`].
#[must_use]
pub fn ta(key: &str, args: &[(&'static str, String)]) -> String {
    let map: HashMap<Cow<'static, str>, _> = args
        .iter()
        .map(|(k, v)| (Cow::Borrowed(*k), v.as_str().into()))
        .collect();
    LOCALES
        .try_lookup_with_args(current(), key, &map)
        .or_else(|| LOCALES.try_lookup_with_args(&EN, key, &map))
        .unwrap_or_else(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tests pin English so the many English-string assertions elsewhere stay
    /// valid regardless of the host's locale.
    fn english() {
        set_by_name("en");
    }

    #[test]
    fn explicit_names_select_and_unknown_falls_back_to_english() {
        set_by_name("en");
        assert_eq!(name(), "en");
        set_by_name("sv");
        assert_eq!(name(), "sv");
        set_by_name("Svenska");
        assert_eq!(name(), "sv");
        // Unknown / garbage / empty → English.
        set_by_name("nonsense");
        assert_eq!(name(), "en");
        set_by_name("");
        assert_eq!(name(), "en");
        english();
    }

    #[test]
    fn a_keyed_string_resolves() {
        english();
        assert_eq!(t("app-name"), "Basher");
    }

    /// The English-fallback guarantee: until `sv` has its own catalogue (and
    /// for any key a translation is missing), a Swedish selection still renders
    /// English rather than the key.
    #[test]
    fn a_language_without_the_key_falls_back_to_english() {
        set_by_name("sv");
        assert_eq!(name(), "sv");
        assert_eq!(t("yes"), "Yes");
        english();
    }

    #[test]
    fn a_missing_key_returns_the_key_and_never_panics() {
        english();
        assert_eq!(t("does-not-exist"), "does-not-exist");
    }
}
