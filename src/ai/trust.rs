//! Session-scoped trust rules: command prefixes the user has approved with `a`
//! at the approval prompt. Rules live only in the session (see DC-028) — they
//! are never persisted, and a dangerous command can never become a rule.

use crate::agent::is_destructive;
use crate::llm::ChatMessage;
use crossterm::event::{KeyCode, KeyEvent};

/// Max number of leading tokens that form a rule (e.g. `docker compose`).
pub const MAX_PREFIX_TOKENS: usize = 2;

/// A command prefix the user approved for auto-approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRule {
    tokens: Vec<String>,
}

impl std::fmt::Display for TrustRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}

impl TrustRule {
    pub fn new(tokens: Vec<String>) -> Self {
        Self { tokens }
    }

    /// `git status`
    pub fn display(&self) -> String {
        self.tokens.join(" ")
    }

    /// Token-prefix match, not character-prefix: a `git status` rule matches
    /// `git status --short` but NOT `git statusx`.
    pub fn matches_command(&self, command: &str) -> bool {
        let words: Vec<&str> = command.split_whitespace().collect();
        words.len() >= self.tokens.len()
            && self
                .tokens
                .iter()
                .enumerate()
                .all(|(i, t)| words[i].eq_ignore_ascii_case(t))
    }
}

/// The first one-to-two tokens of a command, stopping at the first
/// option-looking token (`-…`). `docker compose up -d` → `docker compose`;
/// `git -C /x status` → `git` (the `-C` is an option).
pub fn command_prefix(command: &str) -> Vec<String> {
    command
        .split_whitespace()
        .take(MAX_PREFIX_TOKENS)
        .take_while(|t| !t.starts_with('-'))
        .map(str::to_string)
        .collect()
}

/// The session's allow-list.
///
/// Two kinds of rule, and one storage-level hard deny:
///
/// - **Prefix rules** (`a`): one-to-two leading tokens. `add` refuses any
///   command that [`is_destructive`] flags, so a `rm` rule can never exist
///   (DC-028).
/// - **Explicit commands** (`A`, task 109/DC-096): the *exact* command text
///   the user saw at the prompt and said yes to. Because they saw it, an
///   explicit entry **does** override the destructive refusal — that is the
///   whole point of `A` — but it is exact-match only (never a prefix), and it
///   never survives the session.
///
/// [`auto_approves`](Self::auto_approves) checks explicit entries first, then
/// the prefix rules, then the destructive refusal (which still applies to
/// prefix rules alone).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustRules {
    rules: Vec<TrustRule>,
    /// The exact command lines trusted with `A` this session.
    explicit: Vec<String>,
}

impl TrustRules {
    pub fn new() -> Self {
        Self::default()
    }

    /// Try to add the command's prefix as a rule.
    ///
    /// Returns `Some(rule)` when a (new) rule was stored, `None` when the
    /// prefix is empty or the command is dangerous (hard deny).
    pub fn add(&mut self, command: &str) -> Option<TrustRule> {
        let tokens = command_prefix(command);
        if tokens.is_empty() || is_destructive(command) {
            return None;
        }
        let rule = TrustRule::new(tokens);
        if !self.rules.contains(&rule) {
            self.rules.push(rule.clone());
        }
        Some(rule)
    }

    /// Trust the *exact* command text for this session (the `A` key, task
    /// 109/DC-096).
    ///
    /// Unlike [`add`](Self::add) this bypasses the destructive refusal — the
    /// user read this precise command and answered yes — but it still refuses
    /// empty text, and it stores the command verbatim: no prefix, no
    /// normalization, no wildcards. Returns the command when it was stored
    /// (already-present entries are idempotent).
    pub fn add_explicit(&mut self, command: &str) -> Option<String> {
        let text = command.trim();
        if text.is_empty() {
            return None;
        }
        let text = text.to_owned();
        if !self.explicit.contains(&text) {
            self.explicit.push(text.clone());
        }
        Some(text)
    }

    /// Auto-approve when the command is trusted. Explicit entries win — they
    /// were read by the user and override the danger rule; a prefix rule
    /// still re-prompts for the dangerous set (DC-028).
    pub fn auto_approves(&self, command: &str) -> bool {
        if self.explicit.iter().any(|entry| entry == command) {
            return true;
        }
        !is_destructive(command) && self.rules.iter().any(|r| r.matches_command(command))
    }

    /// The explicit commands, in the order they were trusted.
    #[cfg(test)]
    #[must_use]
    pub fn explicit_commands(&self) -> &[String] {
        &self.explicit
    }

    pub fn clear(&mut self) {
        self.rules.clear();
        self.explicit.clear();
    }

    /// Insert a rule directly (bypassing the hard-deny check of
    /// [`add`]) — for tests of the hard-deny interplay.
    #[cfg(test)]
    pub fn push_rule(&mut self, rule: TrustRule) {
        self.rules.push(rule);
    }

    /// The prefix-rule half of the report: `no prefix rules` or
    /// `2 prefix rules: docker compose, git status`.
    fn prefix_summary(&self) -> String {
        if self.rules.is_empty() {
            return crate::i18n::t("trust-no-prefix-rules").to_owned();
        }
        let joined: Vec<String> = self.rules.iter().map(|r| r.display()).collect();
        crate::i18n::ta(
            "trust-prefix-rule",
            &[
                ("arg1", format!("{}", self.rules.len())),
                (
                    "arg2",
                    format!("{}", if self.rules.len() == 1 { "" } else { "s" }),
                ),
                ("arg3", format!("{}", joined.join(", "))),
            ],
        )
    }

    /// The whole truth for `:trust` (task 109, DC-096, requirement 8): the
    /// prefix rules, the explicit commands (marked `(explicit)`), the policy
    /// in effect and whether AUTO is on. One line, no hidden state.
    #[must_use]
    pub fn render_report(&self, policy: &str, auto: bool) -> String {
        let mut parts = vec![
            format!("policy: {policy}"),
            if auto {
                crate::i18n::t("trust-auto-on").to_owned()
            } else {
                crate::i18n::t("trust-auto-off").to_owned()
            },
            self.prefix_summary(),
        ];
        if self.explicit.is_empty() {
            parts.push(crate::i18n::t("trust-no-explicit-commands").to_owned());
        } else {
            let joined: Vec<String> = self
                .explicit
                .iter()
                .map(|command| format!("{command} (explicit)"))
                .collect();
            parts.push(format!(
                "{} explicit: {}",
                self.explicit.len(),
                joined.join(", ")
            ));
        }
        crate::i18n::ta("trust-trust", &[("arg1", format!("{}", parts.join(" · ")))])
    }
}

/// What an approval-prompt keypress means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalKey {
    Allow,
    Deny,
    /// Describe the command with a small model call.
    Describe,
    /// Trust the command (`a` or `A`). `trusted` is false when `a` is pressed
    /// on a dangerous command — the notice explains, and no rule is stored.
    /// `explicit` is true for `A` (task 109, DC-096): trust *this exact
    /// command* for the session, which overrides the danger rule because the
    /// user read the precise text.
    Trust {
        trusted: bool,
        explicit: bool,
    },
    /// Not an approval key; the prompt stays up.
    Ignore,
}

/// Classify a keypress while the approval prompt is showing.
pub fn classify_approval_key(key: KeyEvent, command: &str) -> ApprovalKey {
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => ApprovalKey::Allow,
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Enter | KeyCode::Esc => {
            ApprovalKey::Deny
        }
        KeyCode::Char('d') | KeyCode::Char('D') => ApprovalKey::Describe,
        // `A` (shift): the exact command, this session — always trusted.
        KeyCode::Char('A') => ApprovalKey::Trust {
            trusted: true,
            explicit: true,
        },
        // `a`: the command's 1-2 token prefix, refused for the danger set.
        KeyCode::Char('a') => ApprovalKey::Trust {
            trusted: !is_destructive(command),
            explicit: false,
        },
        _ => ApprovalKey::Ignore,
    }
}

pub const DESCRIBE_SYSTEM_PROMPT: &str = "You explain shell commands for a user deciding \
whether to allow one. Answer in one short sentence (max ~20 words): what will this \
command do, including any visible side effects. No preamble, no markdown.";

pub const DESCRIBE_MAX_TOKENS: u32 = 200;

/// The messages for the describe call, for the `ui.language` setting in
/// `language`.
///
/// The description is one sentence rendered in the UI, so it follows the
/// interface language (DC-100) — the same sentence the main prompt carries.
pub fn describe_messages(command: &str, language: &str) -> Vec<ChatMessage> {
    let mut system = DESCRIBE_SYSTEM_PROMPT.to_owned();
    if let Some(line) = crate::i18n::prompt_language_line(language) {
        system.push(' ');
        system.push_str(&line);
    }
    vec![
        ChatMessage::system(system),
        ChatMessage::user(format!("Command: {command}")),
    ]
}

/// Keep the first line, trimmed, capped — the description renders inline.
pub fn sanitize_description(raw: &str) -> String {
    let first = raw.lines().next().unwrap_or("");
    let mut out: String = first.trim().to_owned();
    if out.chars().count() > 400 {
        out = out.chars().take(397).collect::<String>() + "…";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
    }

    #[test]
    fn prefix_stops_at_option_and_caps_at_two() {
        assert_eq!(
            command_prefix("docker compose up -d"),
            vec!["docker", "compose"]
        );
        assert_eq!(command_prefix("git status"), vec!["git", "status"]);
        assert_eq!(command_prefix("git -C /x status"), vec!["git"]);
        assert_eq!(command_prefix("ls -la /"), vec!["ls"]);
        assert_eq!(command_prefix("a b c d"), vec!["a", "b"]);
        assert_eq!(command_prefix(""), Vec::<String>::new());
    }

    #[test]
    fn rule_matches_by_token_not_char() {
        let rule = TrustRule::new(vec!["git".into(), "status".into()]);
        assert!(rule.matches_command("git status"));
        assert!(rule.matches_command("git status --short"));
        assert!(!rule.matches_command("git statusx"));
        assert!(!rule.matches_command("git"));
        assert!(TrustRule::new(vec!["Rm".into()]).matches_command("rm -rf /x"));
    }

    #[test]
    fn hard_deny_never_stores_a_rule() {
        let mut rules = TrustRules::new();
        assert_eq!(rules.add("rm -rf /tmp/x"), None);
        assert_eq!(rules.add("sudo apt install x"), None);
        assert_eq!(rules.add("git push --force"), None);
        assert_eq!(rules.add(""), None);
        assert_eq!(rules.add("   "), None);
        assert!(
            rules
                .render_report("confirm risky", false)
                .contains(&crate::i18n::t("trust-no-prefix-rules")),
            "nothing was stored"
        );
    }

    #[test]
    fn add_stores_prefix_and_dedupes() {
        let mut rules = TrustRules::new();
        let first = rules.add("docker compose up -d");
        assert!(first.is_some());
        // A duplicate returns the existing rule (no second copy stored).
        assert_eq!(rules.add("docker compose down"), first);
        rules.add("git status");
        let report = rules.render_report("confirm risky", false);
        assert!(
            report.contains("2 prefix rules: docker compose, git status"),
            "{report}"
        );
        rules.clear();
        assert!(
            rules
                .render_report("confirm risky", false)
                .contains("no prefix rules"),
            "the session's rules are gone"
        );
    }

    #[test]
    fn auto_approves_never_allows_the_danger_set() {
        let mut rules = TrustRules::new();
        rules.add("git status");
        rules.add("docker compose up");
        assert!(rules.auto_approves("git status --short"));
        assert!(rules.auto_approves("docker compose down"));
        assert!(!rules.auto_approves("git push --force")); // rule `git` doesn't exist, and even if it did:
        let mut evil = TrustRules::new();
        evil.rules.push(TrustRule::new(vec!["git".into()]));
        assert!(!evil.auto_approves("git push --force"));
        assert!(evil.auto_approves("git status"));
    }

    /// Task 109 (DC-096), requirement 2: `A` trusts the *exact* command and
    /// that overrides the destructive refusal — but only for that text.
    #[test]
    fn explicit_trust_overrides_the_danger_rule_for_the_exact_command_only() {
        let mut rules = TrustRules::new();
        assert_eq!(
            rules.add_explicit("sudo apt install foo"),
            Some("sudo apt install foo".to_owned())
        );
        // Exact match only: a longer, shorter, or differently-spaced command
        // is still refused.
        assert!(rules.auto_approves("sudo apt install foo"));
        assert!(!rules.auto_approves("sudo apt install bar"));
        assert!(!rules.auto_approves("sudo apt install foo --yes"));
        assert!(!rules.auto_approves("sudo apt  install foo"));
        assert!(!rules.auto_approves("sudo apt install"));
        // The prefix rule machinery is untouched: `a`'s refusal still stands
        // for the danger set.
        assert_eq!(rules.add("sudo apt install foo"), None);
        assert!(!rules.auto_approves("rm -rf /tmp/x"));
        // Empty text is never stored.
        assert_eq!(rules.add_explicit("   "), None);
        assert_eq!(rules.add_explicit(""), None);
        assert_eq!(
            rules.explicit_commands(),
            ["sudo apt install foo".to_owned()],
            "only the one real command was trusted"
        );
    }

    #[test]
    fn explicit_trust_is_deduped_and_cleared_with_the_session() {
        let mut rules = TrustRules::new();
        rules.add_explicit("rm -rf /tmp/build");
        rules.add_explicit("rm -rf /tmp/build");
        assert_eq!(rules.explicit_commands().len(), 1);
        assert!(rules.auto_approves("rm -rf /tmp/build"));
        assert!(!rules.auto_approves("rm -rf /tmp"));
        rules.clear();
        assert!(rules.explicit_commands().is_empty());
        assert!(!rules.auto_approves("rm -rf /tmp/build"));
    }

    /// A prefix rule and an explicit command coexist; the report names both
    /// and marks only the explicit one (requirement 8).
    #[test]
    fn the_trust_report_names_rules_explicit_commands_policy_and_auto() {
        let mut rules = TrustRules::new();
        rules.add("git status");
        rules.add_explicit("sudo systemctl restart nginx");
        let report = rules.render_report("confirm risky", false);
        assert!(report.contains("policy: confirm risky"), "{report}");
        assert!(
            report.contains(&crate::i18n::t("trust-auto-off")),
            "{report}"
        );
        assert!(report.contains("1 prefix rule: git status"), "{report}");
        assert!(
            report.contains("sudo systemctl restart nginx (explicit)"),
            "{report}"
        );

        let empty = TrustRules::new().render_report("auto", true);
        assert!(empty.contains("no prefix rules"), "{empty}");
        assert!(
            empty.contains(&crate::i18n::t("trust-no-explicit-commands")),
            "{empty}"
        );
        assert!(empty.contains("policy: auto"), "{empty}");
        assert!(empty.contains(&crate::i18n::t("trust-auto-on")), "{empty}");
    }

    #[test]
    fn approval_key_classification() {
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('y')), "x"),
            ApprovalKey::Allow
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('Y')), "x"),
            ApprovalKey::Allow
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('n')), "x"),
            ApprovalKey::Deny
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Enter), "x"),
            ApprovalKey::Deny
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Esc), "x"),
            ApprovalKey::Deny
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('d')), "x"),
            ApprovalKey::Describe
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('a')), "git status"),
            ApprovalKey::Trust {
                trusted: true,
                explicit: false
            }
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('a')), "rm -rf /x"),
            ApprovalKey::Trust {
                trusted: false,
                explicit: false
            }
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('q')), "x"),
            ApprovalKey::Ignore
        );
    }

    /// Task 109 (DC-096), requirement 2: `A` (shift) is the explicit trust,
    /// and it is trusted even for the danger set — `a` is not.
    #[test]
    fn shift_a_is_explicit_and_always_trusted() {
        for command in ["git status", "rm -rf /x", "sudo apt install foo"] {
            assert_eq!(
                classify_approval_key(key(KeyCode::Char('A')), command),
                ApprovalKey::Trust {
                    trusted: true,
                    explicit: true
                },
                "{command}"
            );
        }
        // The plain `a` still refuses the danger set, and never claims
        // explicit.
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('a')), "sudo apt install foo"),
            ApprovalKey::Trust {
                trusted: false,
                explicit: false
            }
        );
    }

    #[test]
    fn describe_messages_and_sanitize() {
        let msgs = describe_messages("git push --force", "en");
        assert_eq!(msgs.len(), 2);
        assert!(msgs[0].content.contains("one short sentence"));
        assert!(msgs[1].content.contains("git push --force"));
        assert_eq!(
            sanitize_description("  deletes the branch \nsecond line"),
            "deletes the branch"
        );
        assert_eq!(
            sanitize_description("a".repeat(500).as_str())
                .chars()
                .count(),
            398
        );
        assert_eq!(sanitize_description("  \n  "), "");
    }
}
