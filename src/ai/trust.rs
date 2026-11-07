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

/// The session's allow-list. Storage-level hard deny: `add` refuses any
/// command that [`is_destructive`] flags, so a `rm` rule can never exist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustRules {
    rules: Vec<TrustRule>,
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

    /// Auto-approve only when a rule matches AND the command is not
    /// dangerous — the hard-deny set always re-prompts, rules or not.
    pub fn auto_approves(&self, command: &str) -> bool {
        !is_destructive(command) && self.rules.iter().any(|r| r.matches_command(command))
    }

    pub fn clear(&mut self) {
        self.rules.clear();
    }

    /// Insert a rule directly (bypassing the hard-deny check of
    /// [`add`]) — for tests of the hard-deny interplay.
    #[cfg(test)]
    pub fn push_rule(&mut self, rule: TrustRule) {
        self.rules.push(rule);
    }

    /// `3 rules: docker compose, git status` / `trust: no rules`
    pub fn render_listing(&self) -> String {
        if self.rules.is_empty() {
            return "trust: no rules".to_owned();
        }
        let joined: Vec<String> = self.rules.iter().map(|r| r.display()).collect();
        format!("{} rules: {}", self.rules.len(), joined.join(", "))
    }
}

/// What an approval-prompt keypress means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalKey {
    Allow,
    Deny,
    /// Describe the command with a small model call.
    Describe,
    /// Trust the command's prefix (`a`). `trusted` is false when the command
    /// is dangerous — the notice explains, and no rule is stored.
    Trust {
        trusted: bool,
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
        KeyCode::Char('a') | KeyCode::Char('A') => ApprovalKey::Trust {
            trusted: !is_destructive(command),
        },
        _ => ApprovalKey::Ignore,
    }
}

pub const DESCRIBE_SYSTEM_PROMPT: &str = "You explain shell commands for a user deciding \
whether to allow one. Answer in one short sentence (max ~20 words): what will this \
command do, including any visible side effects. No preamble, no markdown.";

pub const DESCRIBE_MAX_TOKENS: u32 = 200;

/// The messages for the describe call.
pub fn describe_messages(command: &str) -> Vec<ChatMessage> {
    vec![
        ChatMessage::system(DESCRIBE_SYSTEM_PROMPT),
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
        assert_eq!(rules.render_listing(), "trust: no rules");
    }

    #[test]
    fn add_stores_prefix_and_dedupes() {
        let mut rules = TrustRules::new();
        let first = rules.add("docker compose up -d");
        assert!(first.is_some());
        // A duplicate returns the existing rule (no second copy stored).
        assert_eq!(rules.add("docker compose down"), first);
        rules.add("git status");
        assert_eq!(
            rules.render_listing(),
            "2 rules: docker compose, git status"
        );
        rules.clear();
        assert_eq!(rules.render_listing(), "trust: no rules");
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
            ApprovalKey::Trust { trusted: true }
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('a')), "rm -rf /x"),
            ApprovalKey::Trust { trusted: false }
        );
        assert_eq!(
            classify_approval_key(key(KeyCode::Char('q')), "x"),
            ApprovalKey::Ignore
        );
    }

    #[test]
    fn describe_messages_and_sanitize() {
        let msgs = describe_messages("git push --force");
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
