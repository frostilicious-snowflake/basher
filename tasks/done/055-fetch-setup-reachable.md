# 055 — Page fetching could not be set up: four defects, and the token field

- **Type**: bugfix (owner: "The wizard doesn't let me set up page fetching. It
  stays on 'off' and I can't move the cursor to it to change. I thought we had
  this setup — both with the native option AND external crawl4ai.")
- **Origin**: the owner's first attempt to configure page fetching.

## The defects (all reproduced, all fixed)

1. **The state row could not be focused.** It was drawn with the focus marker
   hard-coded off, so the cursor never landed on it.
2. **It looked like a toggle that was not one.** It was rendered as a
   `choice_row` (`‹ off ›`) — an arrow affordance — while nothing changed it,
   and `←`/`→` did nothing.
3. **Enter on it skipped the step** instead of opening the setup, so trying to
   "change" it silently advanced the wizard. Now both the state row and its
   action row open the sub-flow.
4. **Typing a token closed the flow.** On the connect screen `s` and `c` were
   bound to *skip* and *connect instead* while the text fields also accept
   letters — so `homelab_secret_token` triggered them mid-typing and the flow
   vanished. The fields now own the keyboard while they are focused (the
   web-search flow's DC-037 rule, applied where it was missing).

## Also fixed / added

- **There was no token field at all** — a crawl4ai deployment behind a token
  (the owner's bridge) could never be configured. The connect screen now has
  Address / Port / **API key**, the fields are walked with `Enter` (the last
  one tests), and connecting writes `tools.fetch.api_key` (an empty token
  clears a stale key; "off" clears both the URL and the key).
- **The connection test checks the real contract**: `POST /md` with the token,
  not `/health`. A server that answers `/health` but has no `/md` (exactly what
  the owner's bridge did before it was patched) is now reported as such instead
  of reading green; a 401/403 says the token was rejected.
- **The connect screen prefills the crawl4ai default** (`http://localhost`,
  `11235`) so the common case is one keystroke away.
- **No more double caret** (`▊▊`): the task-044 field helper draws one caret and
  the sub-flow added its own.

## Verification

- Unit tests: the field walk visits all three fields and wraps; Enter walks and
  the last field tests (a token-protected server could not be configured
  before); connecting stores the token; an empty token clears a stale key;
  "off" clears both. 1048 tests pass.
- `scripts/smoke_wizard_fetch.py` (11/11) drives the whole route against a
  **local stub crawl4ai** (hermetic): the Tools state row is reachable and
  informational, the sub-flow offers both routes, the connect screen has the
  three rows and prefills the default, `Ctrl+T` fetches through `/md` with the
  token, a wrong token is reported as rejected, "Use this server" wires it, and
  the saved config carries `base_url` + `api_key`.
