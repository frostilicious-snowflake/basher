# 112 — Document RAG: an embedder and an embedded vector store

- **Type**: feature
- **Phase**: Phase 3 — tool integration (DC-005's "MCP-style tool
  registry" — the same bucket MCP / card 095 lives in).
- **Status**: **Scoped — no implementation.** One gate before code: confirm
  the `sqlite-vec` Rust crate's current API against its docs and pin the
  version (it is pre-v1 and moves fast); and confirm the two managed GGUF
  embedding models' repos, quant sizes and pooling modes (research below).
- **Origin**: owner request — *"adding the ability to basher to add an
  embedder model endpoint and have documents embedded and added to a chromadb
  for queries"*, refined by the owner across the session: the embedder must
  support **its own endpoint/key/model or reuse the main `llm` endpoint**, and
  Basher may **manage the embedder itself** with two sane defaults (a standard
  one and a multilingual one). The store engine was explicitly opened to
  research ("investigate if chromadb indeed is the best alternative").

## Description

Give Basher a **local retrieval layer over the user's own documents**: an
**embedder** — a dedicated OpenAI-compatible endpoint, the main `llm`
endpoint, or a model Basher runs itself — turns files into vectors, the
vectors live in a **local embedded vector store**, and the assistant can
**query** it ("what does our docs say about X?", "find the paragraph where we
decided Y") with the source path attached to every hit.

Two halves, one feature:

1. **Ingestion (`rag index`).** A user (or the agent) points Basher at one or
   more directories; Basher walks them, chunks the text, embeds each chunk
   through the one LLM client path, and writes the vectors + provenance into a
   named collection. Re-indexing is **incremental** (content hashes; unchanged
   files are skipped, deleted files are removed) and **honest** (files
   scanned, chunks written, tokens embedded, skipped — reported).
2. **Retrieval (`rag search`).** The agent (and the human) query a collection
   with a natural-language string; Basher embeds the query, asks the store for
   the nearest chunks, and returns them **with their source path and line
   range**, labelled untrusted — exactly the way `fetch_url` and the panel's
   screen snapshot are labelled (README lines 126, 156).

Plus the smallest permanent surface: a **`:rag` built-in** and a
**`:settings` RAG section** (DC-050 parity).

### The research verdicts (2026-11-18, `deepseek-cloud` web session)

Two findings reshaped this card:

1. **The store is *not* ChromaDB.** Chroma's in-process mode is Python/JS
   only; the official Rust client is **HTTP-only**, so "keeping Chroma" means
   a ~350 MB Python sidecar whose headline features (auto-embedding,
   HNSW-in-RAM) Basher would disable anyway because it supplies precomputed
   vectors. The research's recommendation for a Rust, no-docker, no-root
   desktop app is **`sqlite-vec`**: a single Rust crate over **one SQLite
   file**, ~188 KB, cross-platform, with SQL metadata columns for provenance —
   no sidecar at all. Chroma stays documented as the rejected alternative (and
   an external-store mode could be a later "connect" addition), but v1 is an
   **embedded file**. This *removes* the whole managed-store sidecar the
   earlier draft of this card assumed. (Caveat: `sqlite-vec` is pre-v1 with
   breaking changes expected; **LanceDB** is the embedded scale-up path if a
   corpus ever exceeds ~100k chunks.)
2. **The two managed embedders.** The "standard everybody uses" pick is
   **`nomic-embed-text-v1.5`** (768-dim, 8192 ctx, Apache-2.0, ≈84 MB
   Q4_K_M, mean pooling, needs `search_query:`/`search_document:` prefixes).
   The owner's multilingual assumption **`BAAI/bge-m3`** is confirmed (1024-dim,
   8192 ctx, MIT, ≈583 MB Q8, **CLS** pooling) — but the research found a
   stronger managed default in **`Qwen3-Embedding-0.6B`** (1024-dim, **32k**
   ctx, Apache-2.0, an **official** GGUF, higher MMTEB, `last` pooling). See
   open question 4; the card defaults the multilingual slot to **bge-m3**
   (the owner's pick) and names Qwen3 as the recommended alternate.

### Why this is a good fit (and why it is not small)

The project already owns every pattern this needs: an OpenAI-compatible client
path that every model call must go through (CONVENTIONS.md, hard rule), a
per-turn tool registry (DC-005), a local knowledge store that is allowed under
read-only because it is *Basher state* (notes, DC-049), and an always-on
prompt section that teaches a *mechanism* rather than a fixed list (DC-079).
RAG is the natural next knowledge surface beside notes and skills. With
`sqlite-vec` it is also **self-contained** — no second service to install or
supervise for the store itself.

It is **not** small: it is an embeddings client (three modes), a chunker, a
vector-store seam, a managed embedder sidecar, a tool, a built-in, a settings
section, a prompt section and i18n. The v1 scope lock and the phases keep it
shippable.

### Acceptance criteria

- The owner can configure the embedder in `:settings` in any of the three
  shapes (its own endpoint / reuse the main `llm` endpoint / a Basher-managed
  model), press a connection test, and see it pass (or a readable error).
- `:rag index <collection> <path…>` walks the paths, embeds the text and
  writes it to the local store; a second run skips unchanged files and reports
  the deltas; removing a file and re-indexing removes its chunks.
- The assistant can answer a question from the indexed documents by calling
  its `rag` tool, and every hit names its source path (and line range).
- The store is a single local file — no server, no docker, no root, no Python.
- The managed embedder runs a curated model on a Basher-owned llama.cpp
  instance that starts and stops with the app.
- Secrets and obvious junk are never indexed by default (`.env`, `*.pem`,
  `*.key`, `.ssh/**`, `.git/**`, binaries), and a hit is labelled untrusted.
- Every configurable option is reachable in `:settings` (DC-050); i18n keys
  exist in both catalogues; a `scripts/smoke_rag*.py` harness proves the flow.

### Scope lock (v1)

**In:** the embedder in **all three shapes** — a dedicated OpenAI-compatible
**endpoint**, **reuse of the main `llm` endpoint**, or a **Basher-managed**
curated embedding model (two choices: a standard one and a multilingual one) —
every call reached only through `src/llm`; a pure, unit-testable **chunker**;
an **embedded vector store** (`sqlite-vec` over one SQLite file); incremental
indexing with a local manifest; a `rag` agent tool
(`search | index | status | forget`); the `:rag` built-in; the always-on
prompt **mechanism** section + collections-as-state; a `:settings` RAG
section (enable, the three embedder shapes + model picker + test, read-only
collection listing); privacy excludes; untrusted labelling; i18n; a smoke
harness.

**Out (deliberately, each with an ADR line):** an **external/remote vector
store** (a Chroma/Qdrant/LanceDB server as a "connect" mode — the store seam
reserves the shape, but v1 is the embedded file); **auto-retrieval** (injecting
top-k into every turn without the model asking) — v1 is tool-only; PDFs and
other rich formats (text/Markdown/source files only in v1); re-ranking;
hybrid/BM25 search (LanceDB offers it natively if the corpus grows); a browser
UI for the store; indexing the session history, notes or skills automatically
(the user chooses what to index); Windows (tier 3, deferred like the rest of
DC-025).

## Architecture

Read before starting: `src/llm/mod.rs` (the single client path — where the
embeddings call must live), `src/tools/mod.rs` (`build_default_registry`,
built **per turn**), `src/tools/notes.rs` (a local, Basher-state store that is
allowed under read-only), `src/sidecar/llamacpp.rs` (the managed llama.cpp
install/resolve/teardown the managed embedder reuses), `src/sidecar/uv.rs`,
`src/config/mod.rs` (the schema), `src/agent/prompt.rs` (the honesty rule +
the DC-079 skills section + the notes index), `src/settings/*` (rows/actions/
sub-flows, `AsyncJob<T>`), `src/input/builtins.rs` + `src/input/palette.rs`,
`locales/`. Decisions: DC-005, DC-014, DC-017, DC-024, DC-025, DC-034, DC-037,
DC-049, DC-050, DC-066, DC-079.

Facts that shape the design (verified this session):

- **One client path.** CONVENTIONS.md: *"all AI calls go through a single
  abstraction (OpenAI-compatible `/chat/completions`). No direct HTTP calls to
  LLM providers from app code."* `src/llm/mod.rs` is that path. The
  `/embeddings` call therefore becomes a new method/type **in `src/llm`**, and
  the RAG code calls it — it must not `reqwest` an LLM endpoint itself.
- **`Config` is tolerant.** `#[serde(default, rename_all = "snake_case")]`,
  **no** `deny_unknown_fields`, and `Config::save` re-serializes the struct
  (config/mod.rs). So the new `tools.rag` block must exist in the schema *and*
  be written through `Config` — a raw hand-edit of an unknown key would be
  dropped on the next save (the same reason card 095 chose "app owns the
  write").
- **The registry is built per turn** (`build_default_registry(cfg, sidecar)`),
  so enabling RAG takes effect on the **next** turn with no restart.
- **The llama.cpp sidecar is reusable.** `src/sidecar/llamacpp.rs` already
  resolves/downloads/runs the official llama.cpp build for the detected GPU
  and manages a state file + port + teardown (DC-062). The managed embedder is
  a **second instance** of that machinery with an embedding model (llama.cpp
  serves one model per server).
- **Notes are the read-only precedent.** README line 116: a `remember` save is
  *"Basher state, so read-only mode allows them"*. Indexing writes to the
  local store, not the user's files, so the same rule applies.
- **Privacy excludes already exist** (DC-024): the journal redacts `.env`,
  `*.pem`, `.ssh/`. RAG reuses that list as its default exclude set.
- **i18n** is compile-time `.ftl` with hyphen-namespaced keys (DC-066); both
  `en` and `sv` catalogues must carry the new keys.
- **Untrusted labelling** is an established convention for content that enters
  the model from outside (`fetch_url`, the panel snapshot); retrieved chunks
  are the same class of input.

### Design sketch

**Config** (new `Config.tools.rag`, default disabled):

```json
"tools": {
  "rag": {
    "enabled": false,
    "embedding": {
      "mode": "endpoint",
      "base_url": "http://localhost:1234/v1",
      "api_key": "",
      "model": "nomic-embed-text-v1.5",
      "dimensions": 0
    },
    "collections": [
      {
        "name": "docs",
        "sources": ["~/dev/basher/docs", "~/notes"],
        "exclude": [".env", "*.pem", "*.key", ".ssh/**", ".git/**"],
        "chunk_tokens": 512,
        "overlap_tokens": 64
      }
    ]
  }
}
```

- **`embedding.mode`** is the crucial one (owner requirement) — the embedder
  is one of three shapes:
  - **`endpoint`** — a dedicated embeddings endpoint with its **own**
    `base_url` + `api_key` + `model`. For a provider whose embeddings live
    somewhere else than the chat model (or a different key).
  - **`main`** — **reuse the chat model's endpoint**: `base_url` and `api_key`
    are taken from `llm.*` and the two fields above are ignored. `model` is
    still **required** (a chat model is not an embedding model); the panel
    offers a model picker against the live `llm.base_url` exactly as the AI
    step does. This is the "one endpoint, one key, pick an embedding model"
    path many local runtimes (llama.cpp, Ollama, LM Studio, vLLM) support.
  - **`managed`** — Basher **runs the embedder itself**: a curated embedding
    GGUF on a dedicated llama.cpp server (see the two curated choices below).
    `base_url`/`api_key` are ignored; `model` selects a curated id.
- `embedding.dimensions: 0` = let the endpoint decide; a positive value is
  passed through to the request (some providers require it). It is **pinned
  per collection** once indexed (see the gotchas).
- **No `store` block.** The store is a single local file under the config dir
  (`rag/index.db`); a future external-store mode would add a `store` block
  then. Fewer knobs, no service to supervise.

**The two curated managed embedders** (owner requirement: one "standard
everybody uses", one multilingual). Research-verified (2026-11-18):
- **standard:** `nomic-embed-text-v1.5` — 768-dim, 8192 ctx, Apache-2.0,
  ≈84 MB Q4_K_M, **mean** pooling, task prefixes (`search_query:` /
  `search_document:`). Repo: `nomic-ai/nomic-embed-text-v1.5-GGUF`.
- **multilingual:** `BAAI/bge-m3` — 1024-dim, 8192 ctx, MIT, ≈583 MB Q8,
  **CLS** pooling, 100+ languages. GGUF: `gpustack/bge-m3-GGUF` (community).
  *Recommended alternate:* `Qwen3-Embedding-0.6B` — 1024-dim, 32k ctx,
  Apache-2.0, **official** GGUF (`Qwen/Qwen3-Embedding-0.6B-GGUF`), higher
  MMTEB, `last` pooling (open question 4).

Managed embeddings run on a **dedicated llama.cpp instance** (a second
`llama-server`, its own dynamic port and state file), because llama.cpp serves
one model per server and the chat model is not an embedding model. It reuses
`src/sidecar/llamacpp.rs`'s install/resolve/teardown machinery, launched with
`--embeddings --pooling <mean|cls|last> -ub <chunk size>`.

**New modules** (proposed):

- `src/llm/mod.rs` — the embeddings call: builds `POST {base_url}/embeddings`,
  resolves the three modes into `(base_url, api_key, model, dimensions)`,
  parses `data[].embedding`, returns `Vec<Vec<f32>>`; pure request/response
  functions unit-tested against a stub. This is the **only** place that talks
  to the embeddings endpoint.
- `src/rag/mod.rs` — the feature seam: `Indexer` (walk → chunk → embed →
  store, with the manifest diff), `Retriever` (embed query → store query →
  hits), collection/config resolution, and the per-collection embedding
  metadata assert (model + dim + pooling + metric).
- `src/rag/chunk.rs` — the pure chunker: windowed splits with overlap, line
  ranges preserved, no I/O. The unit-test surface (boundaries, overlap,
  empty/binary files).
- `src/rag/store.rs` — the store seam behind a `VectorStore` trait, with a
  **`sqlite-vec`** backend: one SQLite file, one `vec0` virtual table per
  collection (metric fixed at creation) plus a provenance table
  (`path, start_line, end_line, sha, text`). The trait keeps the door open for
  an external backend later.
- `src/rag/manifest.rs` — the per-collection manifest
  (`rag/<collection>.manifest.jsonl`): `{path, size, mtime, sha256, chunks}`,
  append/rewrite like `journal/memory.jsonl`; drives incremental indexing.
- `src/sidecar/embedder.rs` — the managed embedder: a dedicated llama.cpp
  instance (reusing `llamacpp.rs`) for one of the two curated models, with its
  own state file/port and teardown.
- `src/tools/rag.rs` — the agent tool: `rag { action: search | index | status
  | forget, … }`; `search` is read-only, `index`/`forget` mutate Basher state.
- `src/input/builtins.rs` — `:rag` (`status | index [collection] | query
  <text> | add <collection> <path> | rm <collection>`) + palette rows.
- `src/settings/*` — the RAG section: enable, the embedder sub-flow (three
  shapes + model picker + `Ctrl+T` test, the LLM connect-test UI,
  `AsyncJob<T>`), and a read-only collection listing.
- `src/agent/prompt.rs` — an always-on **RAG mechanism** section beside Skills
  (DC-079's rule: teach the capability so the model can never claim it does not
  exist) with the configured collections listed as state.

**Retrieval shape (v1).** Tool-only: the model decides to call `rag`. The
result is a ranked list of chunks, each as
`[source: /path/to/file.md:120-148 · score 0.83]` + the text, wrapped in the
untrusted-content framing `fetch_url` already uses. No automatic context
injection in v1 (deferred — see open question 3).

**Gotchas to encode (research, 2026-11-18).**

- **Dimension and metric are fixed at table creation** (`sqlite-vec`
  `float[N]`, metric set explicitly — use **cosine**). A mismatch is an error,
  never a silent change.
- **Normalize once, consistently.** llama.cpp's `/v1/embeddings` returns
  Euclidean-normalized vectors; normalize whatever an endpoint returns before
  storing, so cosine is well-defined.
- **A model/dimension change forces a full re-index.** Vectors from different
  models are incompatible even at equal dimensions. Encode
  `model + dim + pooling` in the collection metadata, assert it at startup,
  and build a new collection and re-embed before swapping — never mix.
- **`/v1/embeddings` requires pooling ≠ `none`**; set llama.cpp `-ub` ≥ the
  largest chunk so nothing is truncated.

**Honesty.** A hit without a source is never returned; a query against an
empty/absent collection says so; indexing reports what it skipped and why
(unchanged, excluded, binary, too large). The prompt's collections list is the
truth the model is told.

## Requirements

1. `RagConfig`/`EmbeddingConfig`/`CollectionConfig` in `config/mod.rs`:
   `Default` (disabled, empty), the `embedding.mode` enum
   (`endpoint | main | managed`), round-trip + legacy-load tests. No
   behaviour yet.
2. The embeddings call in `src/llm` only, resolving the three modes into one
   request: `endpoint` uses its own `base_url`/`api_key`; `main` uses `llm.*`;
   `managed` uses the live local server URL. Request/response parsing pure and
   unit-tested; a connection **test** that reports model/dimension errors
   readably (the endpoint may not be an embeddings endpoint at all).
3. The pure chunker: deterministic windows with overlap, line-range
   provenance, size/encoding guards; unit tests.
4. The store seam: a `VectorStore` trait + the `sqlite-vec` backend; a
   `vec0` table per collection with cosine, a provenance table, and the
   collection-metadata assert; unit tests against a temp DB file.
5. The **managed embedder**: a dedicated llama.cpp instance (its own dynamic
   port + state file, `src/sidecar/llamacpp.rs` reused) running one of the two
   curated embedding models, launched with the model's pooling mode and a
   `-ub` ≥ the chunk size; the two choices shown with honest size/dimension
   labels; a model or dimension change forces a re-index and says so.
6. Incremental indexing: the manifest diff (new/changed/deleted), content
   hashing, skip-and-report; the same file is never embedded twice.
7. The `rag` tool: `search` (read-only), `index`, `status`, `forget`; a
   non-destructive failure (a failed index leaves the store consistent).
8. Privacy: the default exclude set (DC-024's list) plus `rag.collections[].exclude`;
   binaries and oversized files skipped and counted.
9. Untrusted framing on every retrieved chunk; source path + line range
   mandatory.
10. The always-on prompt **mechanism** section + collections-as-state, with
    the wording pinned by a prompt test.
11. `:rag` built-in + palette rows; `:settings` RAG section with the three
    embedder shapes + model picker + test (DC-050 parity — a new option is not
    done until it has a panel surface).
12. i18n keys in both `en` and `sv`; a `scripts/smoke_rag.py` PTY harness
    (stub embedding endpoint + temp DB) and, if cheap, a
    `scripts/smoke_rag_real.py` (managed embedder install → index → query →
    teardown).

## Implementation plan

Phased so each slice is independently verifiable; the phases may become
separate cards when implementation starts (the 097–103 precedent), but the
scope above is one design.

1. **Schema + config plumbing.** `RagConfig` and friends, defaults,
   round-trip + legacy tests. No behaviour.
2. **Embeddings client + test, all three modes.** `src/llm` gains the
   `/embeddings` call and its pure parsers; mode resolution (`endpoint` /
   `main` / `managed`); a `Ctrl+T`-style test in the settings row. Unit tests
   against a stub; no store yet.
3. **Store seam (`sqlite-vec`).** `src/rag/store.rs`: the `VectorStore` trait
   + the embedded backend (temp-file unit tests); `ensure_collection` /
   `upsert` / `query` / `delete` / `count`; the metric + metadata assert.
4. **Chunker + indexer + manifest.** The pure chunker; the walk → chunk →
   embed → store path with the incremental manifest; `:rag index`/`status`.
   End-to-end against the stub endpoint + temp DB.
5. **The `rag` tool + prompt section.** Register the tool per turn; teach the
   mechanism; make the assistant actually answer a question from the store in
   a smoke test.
6. **Managed embedder.** The two curated models, the dedicated llama.cpp
   instance (pooling + `-ub`), the model picker + honest labels, and the
   model/dimension-change re-index rule. **Confirm the two GGUF repos/quant
   sizes/pooling and pin the llama.cpp flags here.**
7. **Settings section + `:rag` surface + i18n.** The panel rows, the
   collection listing, the embedder sub-flow (three shapes + picker + test),
   both catalogues.
8. **Docs + ADR.** README (a feature bullet + the config reference + the
   roadmap item), `DECISIONS.md` (one DC for RAG; state its relationship to
   DC-005/DC-037/DC-049/DC-079 and record the Chroma→sqlite-vec decision),
   CHANGELOG session summary, minor version bump when implemented (a feature →
   `y`).

## Decisions (locked)

- **The embedder has three shapes, chosen by config** (owner requirement):
  `endpoint` (its own `base_url`/`api_key`/`model`), `main` (reuse the `llm.*`
  endpoint + key, with its own embedding `model`), or `managed` (Basher runs a
  curated embedding model). Every shape calls `POST /v1/embeddings` through
  `src/llm` — the single path. The model name is always explicit: a chat model
  is not an embedding model.
- **Two curated managed embedders, with sane defaults** (owner requirement):
  standard `nomic-embed-text-v1.5`; multilingual `BAAI/bge-m3` (owner's pick),
  with `Qwen3-Embedding-0.6B` named as the research-recommended alternate
  (open question 4).
- **The store is an embedded `sqlite-vec` file, not ChromaDB** (research,
  2026-11-18): Chroma cannot run in-process from Rust, so keeping it would
  mean a ~350 MB Python sidecar whose features we would disable. `sqlite-vec`
  is one Rust crate over one SQLite file — no service, no docker, no root.
  LanceDB is the documented scale-up path. The `VectorStore` trait keeps an
  external-store "connect" mode possible later.
- **Basher supplies precomputed embeddings.** Neither the store nor the
  embedder auto-embeds; the one client path is the only source of vectors.
- **v1 is text/Markdown/source only.** No PDF/office parsing.
- **Indexing is Basher state, so read-only mode allows it** (the DC-049 notes
  rule); the store is local and the user chose the paths.
- **Retrieval is tool-only in v1** (the model asks); auto-injection is
  deferred.
- **Collections and their sources live in `config.json`** (one source of
  truth, DC-050 parity); editing is via `:rag`/the agent, and the panel shows
  them read-only (the card-095 pattern).
- **Every retrieved chunk is untrusted and carries its source.**

## Open questions

1. **`sqlite-vec` pre-v1 risk.** The crate is pre-v1 with breaking changes
   expected. Is the churn acceptable, or should the card pin an exact version
   and vendor the SQL? (LanceDB is the fallback if the corpus or the churn
   argues for it.)
2. **Where does the embedder config live — `tools.rag.embedding` or `llm.embedding`?**
   This card proposes `tools.rag.embedding` (it is a RAG concern and the chat
   model is usually *not* an embedding model). With the `main` mode it is now
   coupled to `llm.*`; owner input welcome either way, and the call goes
   through `src/llm` regardless.
3. **Auto-retrieval: ever?** A future mode could retrieve before every turn
   (or on a heuristic) and inject top-k, which is what makes RAG feel
   seamless — but it costs tokens on every turn and needs a "when/which
   collection/budget" decision. v1 is tool-only; should the card reserve the
   shape for a follow-up?
4. **The multilingual managed default — bge-m3 or Qwen3-Embedding-0.6B?** The
   owner assumed bge-m3 (MIT, well-known, 1024-dim, CLS pooling); the research
   found Qwen3-Embedding-0.6B strictly better on paper (32k ctx, official
   GGUF, higher MMTEB, Apache-2.0, `last` pooling) but newer. The card
   defaults to bge-m3; swap to Qwen3 if the owner prefers the stronger pick.
5. **Collection lifecycle UX.** Is `:rag rm <collection>` (drop the tables +
   manifest) enough, or is a two-Enter confirmation wanted, like the
   model-cache deletion (DC-081)?
6. **Scope of "documents".** v1 indexes explicit directories the user names.
   Should the card also let the agent index the *current repo* on request
   ("index this project") as a one-liner, or is that just `:rag index .`?

## Definition of done

- [ ] Code written and run (smoke test verified)
- [ ] All affected tests pass; `cargo fmt --check` clean
- [ ] Relevant `scripts/smoke_*.py` harnesses run for the touched surfaces
- [ ] CONVENTIONS.md rules respected (no unwrap; the embeddings call stays in
      the one LLM client path)
- [ ] Reachable from `:settings` (DC-050 — enable, the three embedder shapes +
      test, collection listing)
- [ ] Crate version bumped (a feature → `y`)
- [ ] Session summary appended to CHANGELOG.md `[Unreleased]`
- [ ] ADR written (the RAG decision, including the Chroma→sqlite-vec call)
- [ ] Task card moved to `tasks/done/`

## References

- DECISIONS.md DC-005 (MCP-style tools), DC-014 (sidecar lifecycle), DC-017
  (read-only), DC-024 (privacy excludes), DC-025 (portability seams),
  DC-034 (self-bootstrapping services), DC-037 (connect-or-managed), DC-049
  (notes — Basher state under read-only), DC-050 (settings parity), DC-062
  (managed llama.cpp), DC-066 (i18n), DC-079 (teach the mechanism).
- `tasks/095-mcp-servers.md` (the sibling Phase-3 card; its "agent owns UX,
  app owns the write" and read-only-section patterns are reused).
- `src/llm/mod.rs`, `src/sidecar/llamacpp.rs`, `src/tools/notes.rs`,
  `src/agent/prompt.rs`, `src/settings/*`, `src/input/builtins.rs`.
- `scripts/smoke_fetch_real.py`, `scripts/smoke_searxng_real.py` (the real
  install/index/teardown smoke patterns).
- Research session 2026-11-18 (`deepseek-cloud`): vector-store comparison
  (verdict: `sqlite-vec`), the two managed embedders, and the precomputed-
  embedding gotchas. `sqlite-vec` API — **verify against the crate docs and
  pin the version before step 3**.
