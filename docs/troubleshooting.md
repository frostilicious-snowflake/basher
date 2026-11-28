# Troubleshooting

How to capture a trace when the interface feels slow, and how to read it.

## When the interface feels slow

Basher ships its own stopwatch. Run it with tracing on:

```bash
BASHER_TRACE=1 ./basher.sh
```

Everything it measures goes to `~/.local/state/basher/trace-<timestamp>.log` (never `/tmp`): the startup phases (config, splash, wizard, journal, hand-off to the shell), every frame that took more than 25 ms, every event-loop pass over 50 ms, the keystroke→echo latency (`write→echo`, when it exceeds 10 ms — the shell's or an app's own response time, since Basher's echo is event-driven), each AI turn's end (answer size, tool steps, finish reason), and the **whole process tree's memory** every five seconds — Basher, the shell it drives and every service it started.

Reproduce the slowness for a minute or two, quit, and send that file (plus `uname -a`, and whether `$HOME` is on a network mount). One line is enough for most cases:

- big `frame (draw)` or `iteration` times → the main loop is starved (look for an install running: `rss` jumping by hundreds of MB is the signature);
- a `write→echo` line → the shell (or the full-screen app) is slow to respond, not Basher; the echo path is event-driven, so this is the true response time;
- `rss` climbing without end → a runaway sidecar;
- a long `startup (to the app loop)` → the machine's disk or `$HOME` is slow;
- long `turn end` gaps → the model endpoint, not Basher.
