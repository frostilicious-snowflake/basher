# Basher i18n glossary

> Terminology the Swedish translation must keep consistent (task 078/079,
> `plans/done/078-localization.md`). Feed this to the translator alongside the
> worklist. English is the source language; keep the English term in
> parentheses the first time a translation is non-obvious only if it helps.

Basher's own vocabulary — the words that must not drift between screens:

| English | Swedish | Notes |
|---|---|---|
| shell | shell | leave as `shell` (or `skal` only in prose, never in UI labels) |
| prompt | prompt | the `user@host:path$` line |
| command | kommando | |
| terminal | terminal | |
| scrollback | scrollback | |
| topbar | topbar | Basher's top navigation bar |
| status strip | statusfält | the bottom bar |
| settings | inställningar | |
| wizard | guide | the first-run onboarding flow |
| panel | panel | the AI side panel / settings panel |
| theme | tema | |
| AI / assistant | AI / assistent | keep `AI` |
| read-only | skrivskydd | the `RO` mode |
| approval | godkännande | the `allow? …` gate |
| trust | förtroende | session trust prefixes |
| journal | journal | the command/snapshot log |
| snapshot | ögonblicksbild | |
| undo | ångra | |
| session | session | |
| memory | minne | the ghost-text phrase→command store |
| notes | anteckningar | the AI's durable notes |
| skill | skill | leave as `skill` |
| ghost text | spöktext | the inline suggestion |
| context | kontext | token window |
| compaction | komprimering | the context fold |
| tool | verktyg | |
| endpoint | endpoint | leave as `endpoint` |
| model | modell | |
| local model | lokal modell | |
| token | token | |
| context window | kontextfönster | |
| splash | splash | leave as `splash` |

Style rules:

- **Placeholders are code.** `{ $count }`, `{ $port }`, `{ $name }` must appear
  in the translation unchanged (same names, any position).
- **Width matters.** Some strings live in a fixed column (the settings panel's
  label column). Keep a label at least as short as the English where the row is
  marked with a width hint in the worklist.
- **Plurals** use Fluent `select`/`plural` arms, not a single string.
- **Terminal symbols** (`↳`, `✓`, `✗`, `·`, `●`, `⊲`) are layout, not copy —
  keep them.
- **Do not translate**: shell command strings, JSON keys, the `command not
  found` needle, log/trace text, or model/system prompt text.
- Sentence case for labels and hints (no Title Case), as in English.
