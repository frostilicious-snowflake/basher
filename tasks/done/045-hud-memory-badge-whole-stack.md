# 045 — The memory badge covers everything Basher runs

- **Type**: bugfix (owner: "when it comes to the status icon on the bar at the
  top, the one that says how much memory the app is using, it should include
  all the processes owned by basher as well, that is it should include searxng
  (if it's run by us), open-terminal, etc.")
- **Origin**: the badge read `/proc/self/status` only, hiding the sidecars,
  which are the memory-heavy part (a managed SearXNG is ~150 MB).

## Design

`src/hud/ram.rs` gained a process-tree sum: `read_proc_table()` walks `/proc`
once, `sum_tree(entries, root)` adds the RSS of the pid and every descendant,
and `tree_rss_kb()` roots it at this process. `badge()` (the header's text)
uses the tree total, with a one-second cache (`CACHE_TTL`) because the walk
reads every `/proc` entry and the header is repainted every frame; it falls
back to the old self-only value if `/proc` cooperates only partially.

## Verification

- Unit tests: `parse_ppid`, `sum_tree` (children counted, unrelated trees and
  parents not), the existing RSS/format tests.
- Live: the header went from ~7 MB (Basher alone) to ~116 MB with a managed
  SearXNG running — the services are now visible.
