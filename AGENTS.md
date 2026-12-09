# Tempo — Agent & Contributor Guidelines

Tempo is a native macOS DAW in Rust 2024:
- `crates/`: the active Tempo workspace, currently being written from scratch by hand by the user.
- `prototype/`: read-only v0 reference implementation (`prototype/crates/tempo-core` + `prototype/crates/tempo`) kept for architecture, DSP, AppKit, and Metal reference (`cargo run --manifest-path prototype/Cargo.toml`).

## General Rules
- Call the project **Tempo** (never "Tempo DAW").
- **Hands off `crates/` unless explicitly asked:** the user is writing the foundational Tempo code by hand to build deep ownership of the system. Do **not** create, edit, or write code in `crates/` unless the user explicitly asks you to; default to explaining, reviewing, debugging, and discussing design.
- Leave `prototype/` and `old/` untouched unless explicitly asked.
- Keep `cargo test --workspace --offline`, `cargo build --offline`, and `cargo doc --workspace --no-deps --document-private-items --offline` warning-free (0 compiler and 0 rustdoc warnings).

---

## Documentation & Comment Standard

Our doc and comment style blends the best practices from `ripgrep`/`jiff` (module essays & *why-only* inline comments), `tokio`/`bytes` (thread/memory-ordering contracts, intra-doc links, `// SAFETY:`), `kurbo`/`vello` (explicit coordinate spaces & units), `gpui`/`egui` (zero builder doc-spam, rich OS/GPU quirk notes), and `firewheel` (explicit RT-thread vs main-thread labeling).

### 1. Crate & Module Landing Docs (`//!`)
Every crate root (`lib.rs`, `main.rs`) and major subsystem root (`model`, `dsp`, `engine`, `app`, `ui`, `arrangement`, `macos`, `gpu`, `jobs`, `viewport`) starts with a concise `//!` overview covering:
- **Responsibility & boundaries:** what the module owns and what it intentionally does *not* know about (e.g. `tempo-core` has zero UI/Metal knowledge; `ImportManager` stays outside `Project`/`UndoHistory`).
- **Thread / RT contract:** explicitly state which thread tier runs it (`Main thread`, `CoreAudio RT thread — zero alloc/lock/drop`, `JobRunner worker pool`).
- **Entrypoint map:** clickable intra-doc links (`[`Type`]`, `[`Type::method`]`) to the key types/functions, plus a small ASCII flow diagram when it clarifies a multi-stage pipeline.

### 2. Item Doc Comments (`///`)
- **Lead with one tight summary sentence** (rustdoc displays the first paragraph in module index tables).
- **Use intra-doc links** (`[`Tick`]`, `[`AudioRenderer::render_block`]`) instead of plain backticks when referencing in-scope or reachable Rust symbols, so rustdoc verifies them.
- **Always state units & coordinate spaces** whenever non-obvious:
  - Musical time (`Tick`, `960_000 PPQN`) vs sample counts (`u64` at output device SR vs asset native SR).
  - Logical points (`f32`, top-left origin) vs physical pixels (`logical * scale_factor`) vs AppKit bottom-left Y-up coordinates.
  - Half-open intervals `[start, end)`, linear amplitude vs dBFS, linear light vs sRGB vs OKLab.
- **Always state thread/RT contracts** on types crossing thread boundaries (`TripleBufferTx`/`Rx`, `Telemetry`, `AudioEngine`, `JobRunner`, `ImportManager`).
- **Skip doc-spam** on self-evident getters, trivial setters, or obvious struct fields unless there is a non-obvious default, clamp, or invariant (e.g. fallback to `DEFAULT_SAMPLE_RATE`).
- **Never document call sites or consumers:** describe what an item does and its own invariants/contract — never list where or by whom it is called (e.g. avoid `"used by X"`, `"called from Y"`), because callers change and comments go stale.

### 3. Inline Comments (`//`)
- **Explain *why*, never *what*:** keep inline comments for non-obvious invariants, math tricks (telescoping endpoint deltas, IEEE-754 `fetch_max`, OKLab mixing), platform/GPU quirks (`setWantsLayer` before `DuringViewResize`, `presentsWithTransaction`, `setReleasedWhenClosed(false)`), and ordering constraints.
- **Delete narrating, caller-listing, or stale comments:** remove comments that restate the next line of Rust, name specific call sites/consumers, or reference deleted mechanisms.
- **Mandatory `// SAFETY:` on every `unsafe` block:** state the exact invariant justifying soundness (memory ordering, SPSC exclusivity, AppKit main-thread / Objective-C selector contract).

### 4. Verification
- Both crates enable `#![warn(rustdoc::broken_intra_doc_links)]`.
- Generate and verify docs with:
  ```sh
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items --offline
  ```
- Browse rendered docs locally with `--open` (the `--document-private-items` flag exposes private modules inside the `tempo` binary crate).
