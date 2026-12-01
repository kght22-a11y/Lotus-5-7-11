# Lotus 5-7-11: AI Exchange, Review & Provenance Design

Design checkpoint, 2026-11-20. Covers a review of `lotus5711.zip` and the design decisions made in this session.

## Status at a glance

- **Sequencing decision:** finish the UI before starting AI integration. More UI is still to be hashed out.
- **Code verified:** the workspace builds and all 65 tests pass (14 CLI, 44 core, 2 edge, 5 vector raster). `lotus-gui` builds and has no tests of its own. The tests were run with an older cargo and a regenerated `Cargo.lock` in a scratch copy, because lock version 4 needs a newer cargo. The original lockfile was not touched.
- **Labels used below:** **Decided** means it was your call. **Proposed** means it is a suggestion that has not been confirmed. **Open** means it still needs a decision.

## Where the code stands

**Built since the 2026-11-10 progress report**

- Hershey stroke font, subpixel rasterizer and the BASIC turtle (11-15), all tested end to end.
- Cell overlays have started. `Cell` gained `col_span`, `row_span` and `overlay`. `Sheet` gained custom column widths and row heights, `cell_rect()` and `cell_obfuscates_data()` (the red line that signals data tucked under a large cell or curtain).
- `lotus-gui` crate with `GeoWorks::window()` in `view/gui.rs`. It renders a window and a triangle to `lotus_beta_ui.bmp`. One new integration test covers it.

**Gaps**

- The span, overlay and width fields are not written by the storage reader/writer, so they would be lost on save and reload. They are untested and nothing outside `cell.rs` and `sheet.rs` calls them.
- The GUI is a one-shot BMP export. There is no window (`winit` + `softbuffer`), no input, no AI focus cursor and no cell-to-document navigation yet.
- `HANDOVER.md` and `PROGRESS-REPORT.md` were last updated 11-15 and do not mention the overlays or the GUI.
- The 11-19 `pre-realign` backup has a flattened `src/` layout, but the live tree is still `crates/`. It is unclear whether the realign was rolled back or never started.
- The Linux build in `COMP_PLAN.md` is unchecked, and the Windows exe from 11-13 predates the vector work.

## AI integration: three lanes

**Decided**

1. **Manual copy/paste.** Generate Z-layer updates to paste into a chat interface, and provide an input to paste Z-layer updates back from the chat.
2. **Automatic file parser.** On the AI's turn, the file reloads every few seconds to pick up the AI's direct changes. On the human's turn, the human reviews the AI's updates and accepts or rejects them before making their own.
3. **API pipe (preferred).** A pipe to an API such as OpenAI's, or similar.

**Observation (proposed framing):** all three lanes deliver the same thing, a Z-layer batch. If the batch format and the review step are built once, the lanes differ only in transport.

**What exists today:** appended `<history>` batches are staged as pending when the workbook is loaded or reloaded; they do not affect worksheet composition until accepted. The app can preview and accept, keep as a note, or discard the next pending layer. A current-sheet accept-always setting is persisted. The AI menu can copy populated cells in the current selection as a paste-ready Z-layer batch and import clipboard batches into pending review, bypassing accept-always. There is no timer-based poller yet.

## Turn flag

**Decided**

- The turn flag lives in the settings, not in the base workbook.
- The UI trigger is similar to Enter / Shift+Enter in a traditional AI chat interface.
- The AI can set the flag as a Z update, or directly when it manipulates the file.

**Code today:** a `<settings>` region outside the base sheets persists turn owner, turn ID, and current-sheet accept-always grants. Ctrl+Enter commits any active cell edit and hands off the turn. External turn-flag updates from AI-written files are not yet imported.

**Proposed**

- Record turn changes as appended records, where the last one wins.
- A pass is valid only from the side that currently holds the turn. That stops the AI grabbing the turn mid-edit and resolves simultaneous writes cleanly.
- Enter already commits a cell edit in the grid, so the hand-off needs a different chord (for example Ctrl+Enter) plus a slash-menu entry.

## Review step: dispositions

**Decided**

- The review needs more than accept / accept always / reject. It should work much like the "accept" / "accept always" prompts in agentic CLIs.
- A Z layer can be **kept** as part of a turn but not as part of the sheet going forward. It is still data that might need referencing later.
- Accept-always is limited to the current sheet.
- A flat rejection is discarded. A rejected layer explicitly kept as a note goes into a separate ordered notes pile, not the active sequence and not the cell-reference space. Notes are not hashed; only accepted layers that change project state enter the provenance chain.
- Accepted layer addresses populate the active sequence. The manifest tracks layer disposition and the separate notes pile preserves kept notes in order.

**What this means in the code**

- `composite_at_z` applies accepted overlays only. The manifest stores each layer's turn/index address and workbook-wide active order, with a sheet-local history position for composition.
- Incoming external layers are pending and unhashed. Acceptance appends to the active sequence; plain rejection removes the pending layer and its manifest entry; keeping it stores it in the separate ordered notes pile.
- The manifest preserves ordered statuses for pending, accepted, kept, and locked-in layers. Notes never enter sheet composition or cell-reference resolution.

**Proposed**

- A model reading the file can read the manifest first and know what is live, kept or rejected without opening any layer.
- The bag can sit in the binary end of the file, marked not to parse unless asked, and be reachable through pointer cells.

## Merge down

**Decided.** The file merges down like a Photoshop PSD, on request, in three ways:

- **Checkpoint.** A prerendered point in the history. It does not change the Z layers at all. It holds the fully calculated state as a starting point, so loading starts there and only runs the layers after it. All active layers are retained. Meant to run automatically every hundred or more turns, saving a lot of compute over time.
- **Lock-in.** Locks into a new base state and keeps the history as provenance. This is the most common manual merge. Afterwards a layer can no longer be switched off; changes are made as direct edits to the book. The current implementation retains prior data in archived segments, so it does not remove dead links from those archives.
- **Fresh book.** Merges into a fresh book with no history, like a template or a log sheet. This is how a new base workbook starts.

**Proposed details**

- A checkpoint records the chain head it was built from. The loader compares it to the chain and rebuilds on a mismatch.
- The exact Lock-in base-marker and historical-browsing behavior remains unconfirmed. The coordinator-selected implementation below uses non-destructive archived segments without renumbering.
- A fresh book is a new file and leaves the old one intact (assumed, not confirmed).

**Decided (2026-11-30):** block every merge-down operation while pending layers remain. Checkpoint capture and an in-memory fresh-book snapshot use the shared guard. Checkpoints retain accepted history and store a fully recalculated composed state, but the loader does not yet trust them as a replay shortcut because secure chain validation is unavailable. Lock-in is explicit and on-demand, not automatic after accepting a layer.

**Provisional implementation detail (2026-11-30):** Lock-in composes the active state into the current base, archives the prior base and active segment, marks its accepted layers `LockedIn`, and clears only the active segment. It preserves addresses, snapshots, and provenance records without deletion or renumbering. Archived segments can be browsed through a separate model API and cannot be selected through current `sheet_at_z()` composition. This is the coordinator-selected non-destructive default, not a precise user-confirmed history policy. Fresh-book creation remains model-only and does not write or replace a file; the separate-file/save behavior is assumed, not confirmed.

## Provenance, trust and deletion

**Decided**

- Z layers will be Merkle chained, if they are not already. An experiential AI cannot be built if it cannot trust its memory.
- Only accepted layers that change project state enter the provenance chain; pending layers are not hashed. A flat rejection is discarded. A rejected layer kept as a note goes into a separate, ordered notes pile, is not referenceable as a cell, and is not hashed.
- Once an accepted state layer has entered the chain, it can only be tombstoned. There are two kinds:
  - **Soft tombstone:** keeps the data and needs no chain patch. It is just saying goodbye to the layer for now.
  - **Hard tombstone:** for sensitive data that has to be deleted. A chain patch is left in place and the data is overwritten in place.
- Accepted-layer chain hashes will be **salted**. This replaces the earlier idea of a 128-bit minimum on its own, because hash length does not stop brute-forcing of small inputs. An attacker guesses the input and compares hashes, so a short input stays guessable at any hash size.

**Proposed**

- A random per-layer salt of at least 128 bits, stored inside the layer and overwritten with the data on a hard delete. Salt every layer (about 16 bytes each), since it is not known in advance which will hold something sensitive.
- Decisions (accept, keep, tombstone) are appended as chained records. The manifest is then a derived cache of those decisions, so it cannot be edited without leaving a trace.
- A hard delete must explicitly invalidate any checkpoint covering that layer. The chain head hash is unchanged by design, so the checkpoint check alone would still pass. It must also scrub derived copies: later layers, cached formula results and rendered `{{cell:...}}` references in documents. The dependency graph and document links can list them.
- Lotus cannot reach copies outside the file: old backup folders, text pasted into a chat in lane 1, or anything sent to an API in lane 3.
- Hard delete is a human-only operation, so the AI can never trigger it.

## Design principles

- Nothing is built for one thing. Every piece doubles as context management, and nothing is wasted.
- The AI never edits the workbook itself. It submits Z-layer updates and the user side incorporates them. Direct file writes by the AI are limited to layer submission and the turn flag.
- Any model that can read the file can use it, with nothing else brought to the table. The workbook (cells, pointers, collars, table of contents) is the context management.

## Decisions recorded 2026-11-30

- Turn grouping is stored in each layer address.
- Accept-always applies only to the current sheet.
- Flat rejection discards the layer. Rejection with keep stores it in a separate, ordered notes pile; notes do not affect sheet state, are not cell-referenceable, and are not hashed.
- A merge is blocked while any layer is pending review.
- Ctrl+Enter hands off the turn.
- Accepted state layers use 256-bit hash outputs. The implementation must obtain salt from a secure host-provided entropy source; no dependency is to be added.
- The API lane uses the OpenAI-compatible chat-completions shape so it can work with Ollama, local models, and cloud providers.

## Remaining implementation questions

- Which host implementation supplies secure salt bytes? The core and GUI dependency trees contain no crypto, secure-entropy, or HTTPS transport dependency; `Host` exposes no entropy or network method. Secure salted hashing and API transport remain blocked without safe host support or adding dependencies.
- How are API endpoint, model, and credentials configured and stored? No settings region or credential store exists yet.
- Secure salted hashing is deliberately disabled until a secure dependency-free implementation and host entropy source are available. Checkpoint load acceleration, fresh-book file creation, tombstones, and API transport remain work to do. Exact Lock-in retention semantics remain provisional.

## Suggested order of work

This is a proposal and follows your decision to finish the UI first.

**UI**

1. Persist the span, overlay and width fields in storage, with roundtrip tests, and wire `cell_rect` into rendering.
2. Build the live window (`winit` + `softbuffer`) over the rasterizer, with input.
3. Leave layout room for a pending-changes view, a turn indicator and a paste pane, using the Z-layer compare that already exists.

**AI integration**

1. Layer address and turn model, plus the manifest.
2. Settings region and turn flag, with their own import path through the poll guard.
3. Staged import in place of the current auto-accept, then the three lanes. Lane 2 has the most already built.
4. Merge-down, the Merkle chain, tombstones and salting.

## Work log

### 2026-11-30: File/cell menu actions and exchange implementation status

- Added File > Import cell and File > Export cell. Import reads a typed path through `Host`, stores the exact bytes as a named binary asset in the current cell, and is undoable. Export writes the current cell's native content bytes (including exact blob bytes) through `Host`; read/write errors are reported in the status line.
- Added regression coverage for import, export, undo, and file I/O failures. `cargo check -p lotus-core`, the three focused file-menu tests, and `cargo test -p lotus-core` all pass (208 unit, 2 edge, 7 vector-raster; 0 failures). `git diff --check` passes. No dependencies were added.
- An exploratory `cargo check -p lotus-core --no-default-features` did not pass; the no-std path still lacks math support (including `libm` and float math operations) and has an `alloc::format` import issue in the reader. These are left for the separately deferred math/no-std work; no dependency was added.
- At this pass's cutoff, pending review and the broader exchange design were still unimplemented. The subsequent core phase below adds staging, review actions, turn settings, and active-sequence composition; manual paste exchange, merge-down operations, secure salted hashing, and an API transport remain outstanding.
- The user has resolved the design choices listed in “Decisions recorded 2026-11-30.” The core state/review decisions are implemented below; secure entropy and API endpoint/model/credential storage still need host/settings design.
- The previous “Mouse resizing, cursor parsing, document previews, and Z-layer provenance” log described the then-active placeholder chain behavior. The core review phase below disables that insecure placeholder rather than producing hashes.

### 2026-11-30: Core exchange, review, active sequence, and turn state

- Workbook-wide active order now records each accepted layer's `(turn, index)` address, sheet ID, and sheet-local history Z. Composition at a workbook Z position applies only accepted layers up to that position.
- Appended external `<history>` layers are staged in order as pending. The serialized `<pending>` and `<notes>` sections retain their respective order; accepted state layers round-trip with addresses and local Z.
- Added review commands to preview the next pending layer, accept it, keep it as an unhashed note, or discard it. Accept-always is limited to the enabled sheet and auto-accepts future incoming layers for that sheet only.
- Added serialized settings for turn owner, turn ID, and accept-always sheets. Ctrl+Enter commits an active cell edit and hands the turn to the other owner.
- Added `can_merge_down()` as the common guard; it refuses while pending layers remain. Merge-down commands are not present yet.
- Disabled fake chain hashes and deterministic salt generation. Accepted changes are not hashed until secure dependency-free hashing and a secure host entropy source are available. API transport remains deferred until the host/settings layer can handle OpenAI-compatible endpoint, model, and credentials safely. No dependencies were added.
- Regression tests cover staging, ordered composition across sheets, acceptance, current-sheet accept-always, note order and separation, unrecorded rejection, pending merge blocking, settings roundtrip, turn handoff, and explicit refusal of placeholder hashing.
- Final verification: `cargo test -p lotus-core` passes (213 unit, 2 edge, 7 vector-raster; 0 failures); `cargo check -p lotus-core` and `git diff --check` pass. `cargo fmt --package lotus-core -- --check` reports formatting differences across the existing crate, including untouched files; formatting the entire crate would create unrelated changes, so no mass-formatting was applied.
- No dependencies were added. Changed source/test files in this phase: `crates/lotus-core/src/app/mod.rs`, `crates/lotus-core/src/app/tests.rs`, `crates/lotus-core/src/model/workbook.rs`, `crates/lotus-core/src/storage/mod.rs`, `crates/lotus-core/src/storage/reader.rs`, `crates/lotus-core/src/storage/writer.rs`, `crates/lotus-core/src/tui/menu.rs`, `crates/lotus-core/src/zlayer/chaining.rs`, `crates/lotus-core/src/zlayer/manifest.rs`, `crates/lotus-core/src/zlayer/mod.rs`, and `crates/lotus-core/tests/vector_raster.rs`.
- Byte-for-byte pre-edit backups are under `C:\Users\Poop\.copilot\session-state\4db36d75-21b8-48f3-8fb9-886c315c4085\files\backups\`; verified SHA-256:
  - `app-mod.rs.review-core-20261130.bak` — `CF53C466A4D28AA90E265E33226DE6B61F28A00690077268B2CC15EEEE89BF59`
  - `app-tests.rs.review-core-20261130.bak` — `18C88314989446306EDD963F610424956BFCE6BC8D9F7FCB72BFA164070F0965`
  - `workbook.rs.review-core-20261130.bak` — `B6DC283B11976931D71CCD7F989724A53CBA0EE89275156FCB2C74D34AB6589A`
  - `storage-mod.rs.review-core-20261130.bak` — `82D737AEA557D7A516E5456BA31870F48A27433EB350FF0CCA6B7A2E18974CB3`
  - `reader.rs.review-core-20261130.bak` — `71F839AE2E9F5AA3E51AA957FF820C29ED5BC5CC805037438483EFDB028AE72C`
  - `writer.rs.review-core-20261130.bak` — `509D50EF7B8D56FE6B5641D2F424CE2AC90707FEF2F049A42D5E92921FC0CC54`
  - `menu.rs.review-core-20261130.bak` — `C83F53470D448C50C3B7C631252E7649EF82D768A44FFFEABAE0DC412E1D7D64`
  - `chaining.rs.review-core-20261130.bak` — `FF7D58F0F3AF20F989727DF443F6631108D78E2D0157FB2BC29AC9711C7ED331`
  - `manifest.rs.review-core-20261130.bak` — `50C5A67B25CAFD2DA2648322F04EB4760B667C49221C38FC771DA3C69AF20310`
  - `zlayer-mod.rs.review-core-20261130.bak` — `A14E9C9071E0D1DFB16A5465F2131BA958B8DAFD9D9EF09181E50069A2FF458F`
  - `vector-raster.rs.review-core-20261130.bak` — `832B14D421D41CA23EA71B60575F0629704CC8C2B218A17B4172F4DDFB6B6B79`
  - `design.md.review-core-20261130.bak` — `87AF889FE5FD0B7FAF0DB74A877D1EE035D1EE500CA3F14BCDE5E9E325081529`

### 2026-11-30: Manual copy/paste exchange lane

- Added AI-menu actions to copy the populated cells in the current selection as a workbook-shaped pending Z-layer batch and import pasted clipboard batches. The copied batch uses the next `(turn, index)` address and existing cell serialization.
- Pasted batches are parsed through the workbook reader, validated as pending-only, then staged atomically with `stage_layer`; they bypass accept-always and never alter active worksheet state until reviewed. Invalid batches and unknown destination sheets leave the workbook unchanged.
- Focused regression tests cover export roundtrip, pending-only parsing, accept-always bypass, and atomic failure. `cargo check -p lotus-core`, the five manual-exchange tests, and `cargo test -p lotus-core` pass (218 unit, 2 edge, 7 vector-raster; 0 failures). `git diff --check` passes. One pre-existing unused-`Result` warning remains in `app/tests.rs`; no dependencies were added.
- Changed source/test files: `crates/lotus-core/src/storage/mod.rs`, `crates/lotus-core/src/app/mod.rs`, `crates/lotus-core/src/app/tests.rs`, and `crates/lotus-core/src/tui/menu.rs`.
- Byte-for-byte pre-edit backups are in `C:\Users\Poop\.copilot\session-state\4db36d75-21b8-48f3-8fb9-886c315c4085\files\backups\`; verified SHA-256:
  - `storage-mod.rs.manual-exchange-20261130.bak` — `841F68327629F1A9BBE9211F506D5D22C1DB1880673A4864311E1CD2C76BD53C`
  - `app-mod.rs.manual-exchange-20261130.bak` — `93C938C332EE70158F046FA989CDBE13B3AE25C5B3D0FAA5869F0934E9E32D52`
  - `app-tests.rs.manual-exchange-20261130.bak` — `9EECEDF326C21E0DD6E82A321C0AADD22D2735E88F6D82A4B79F3F5D4B6C51D4`
  - `menu.rs.manual-exchange-20261130.bak` — `B4A5D8B8754B80267026ADC097D188274839979E797AD41852AD61857397A667`
  - `design.md.manual-exchange-20261130.bak` — `9F68E1B2B7DCDB7316E589B0F95A384A2C001EC3525E30F571B23436D7453336`

### 2026-11-30: Merge-down operations

- Added checkpoint capture at the current active Z. It recalculates the composed workbook, stores snapshots for every sheet, and serializes them without changing base sheets, accepted layers, manifest order, or notes. Pending layers block checkpoint creation. The loader round-trips checkpoints but deliberately rebuilds from base plus accepted layers rather than trusting a snapshot as an optimization until it can validate checkpoint integrity.
- Added `fresh_book_snapshot()`, which returns a new in-memory workbook with current composed state as its base and no accepted history, checkpoints, or chain. It preserves workbook metadata, documents, and settings; the source workbook remains unchanged. It blocks while pending layers or kept notes exist to avoid losing review data. No file is written or replaced.
- Added File > Merge down > Checkpoint and Lock-in entries. Lock-in reports a blocker after the pending-layer guard: the proposed base-marker / history-browsing behavior is not a confirmed decision. The operation itself remains unimplemented rather than choosing those semantics. No automatic checkpoint cadence was added because the design does not specify an exact threshold.
- Regression tests cover checkpoint persistence, active history retention, formula recalculation, sheet layout preservation, fresh-book materialization/source immutability, and pending/note blockers. `cargo check -p lotus-core`, focused merge tests, and `cargo test -p lotus-core` pass (223 unit, 2 edge, 7 vector-raster; 0 failures); `git diff --check` passes. No dependencies were added. Secure salted hashing/entropy, API transport/settings, and merge-down behavior dependent on unresolved decisions remain deferred.
- Changed source/test files: `crates/lotus-core/src/model/workbook.rs`, `crates/lotus-core/src/model/mod.rs`, `crates/lotus-core/src/storage/reader.rs`, `crates/lotus-core/src/storage/writer.rs`, `crates/lotus-core/src/storage/mod.rs`, `crates/lotus-core/src/app/mod.rs`, `crates/lotus-core/src/app/tests.rs`, and `crates/lotus-core/src/tui/menu.rs`.
- Byte-for-byte pre-edit backups are in `C:\Users\Poop\.copilot\session-state\4db36d75-21b8-48f3-8fb9-886c315c4085\files\backups\`; verified SHA-256:
  - `workbook.rs.merge-down-20261130.bak` — `E669BCC3BEC6BD8021B612578940D901ADEE106D0694CD2FFE50AD215AD131CB`
  - `model-mod.rs.merge-down-20261130.bak` — `F1D3AFEA6E56F8CB7D8601690CDA901D771A7D376B53A84B214A5B11AC3267B6`
  - `reader.rs.merge-down-20261130.bak` — `DCCB9BC1A148ED52B0FE093DB78139224DF7165E37C5E986DC469A809720B41E`
  - `writer.rs.merge-down-20261130.bak` — `E4B79A1283B9F078107F3DFD999DBF1C267A9E25AD0F364E27E89A85FAD61626`
  - `storage-mod.rs.merge-down-20261130.bak` — `E34FC5E70104BF037617FFA21507D251838339C42BAFC7646529125C48E412A9`
  - `app-mod.rs.merge-down-20261130.bak` — `2F2477560C60CA6AC09603214CAA7ABAB3AE56EC6D9B7E41A345F648D2DD5CD9`
  - `app-tests.rs.merge-down-20261130.bak` — `69CD4475A54F719472D13FE080305A1E94EB8584D54D7B4B09D1BABA5473735C`
  - `menu.rs.merge-down-20261130.bak` — `B2ADA715DF83D07CA614FF75FBF23A0DA65244A452670DA769E5EBE2C4C7A18B`
  - `design.md.merge-down-20261130.bak` — `9617BF3ADA9B76E5791BCE959C1F53AC859317E18AD9160C200B025773C9C651`

### 2026-11-30: Mouse resizing, cursor parsing, document previews, and Z-layer provenance

- Added mouse dragging on row and column header boundaries, with model size bounds, selection preservation, one undo step per resize, and focused pointer regression tests.
- Fixed cursor parsing by removing the misplaced cursor branch from cell-value parsing and parsing top-level cursor coordinates as `u32`; added out-of-range coverage.
- Fixed linked-document previews to show the first rendered body line rather than repeating the Markdown section heading. Corrected the preview fixture to use the documented `{{cell:A1}}` template and made fixture-write failure explicit.
- Kept a workbook's manifest and Merkle chain synchronized when recording history layers, using the same idempotent reconciliation method during deserialization. The roundtrip test now asserts provenance entries as well as composed sheet values.
- No dependencies were added. Changed source/test files: `crates/lotus-core/src/app/mod.rs`, `crates/lotus-core/src/app/tests.rs`, `crates/lotus-core/src/model/workbook.rs`, `crates/lotus-core/src/storage/reader.rs`, `crates/lotus-core/src/storage/mod.rs`, and `crates/lotus-core/src/view/workspace_view.rs`.
- Verified with both focused regression tests, `cargo check -p lotus-core`, and `cargo test -p lotus-core`: all passed (205 unit tests, 2 edge tests, 7 vector-raster tests; 0 failures). One existing unused-`Result` warning remains in the cursor reload test at `app/tests.rs:1166`.
- Byte-for-byte SHA-256-verified backups were saved before editing under `C:\Users\Poop\.copilot\session-state\4db36d75-21b8-48f3-8fb9-886c315c4085\files\backups\`:
  - `mod.rs.bak` — `crates/lotus-core/src/app/mod.rs`
  - `app-tests.rs.bak` — `crates/lotus-core/src/app/tests.rs`
  - `workbook.rs.bak` — `crates/lotus-core/src/model/workbook.rs`
  - `reader.rs.bak` — `crates/lotus-core/src/storage/reader.rs`
  - `storage-mod.rs.bak` — `crates/lotus-core/src/storage/mod.rs`
  - `Lotus 5-7-11 AI Exchange, Review & Provenance Design.md.bak` — this document before this log was appended

### 2026-11-30: Provisional on-demand Lock-in and capability review

- Implemented explicit on-demand Lock-in. It refuses while pending layers exist, materializes recalculated active state as the new base, archives the previous base and active segment, marks accepted layers `LockedIn`, and clears only the active history/checkpoints. The coordinator-selected history-retention details remain provisional, not a precise user-confirmed policy. No accepted layer is automatically locked; addresses and provenance records are neither deleted nor renumbered.
- Added archive browsing through a distinct model API; locked-in snapshots are excluded from current `sheet_at_z()` composition. Persisted locked-layer addresses and archived segments as length-delimited workbook bytes. Older archives are kept at the top level and stripped from archived copies to avoid recursive archive growth.
- Fresh Book remains model-only: `Host` has no destination picker or create-new/no-overwrite operation. The Win32 host's `write_file` delegates to `std::fs::write`, which can truncate an existing path; checking with `read_file` cannot safely prove a path does not already exist. Therefore no Fresh Book file-writing menu action was added.
- Dependency/capability check: `cargo tree -p lotus-core --depth 1` lists no dependencies; `cargo tree -p lotus-gui --depth 1` lists only `lotus-core`. The core manifest has an empty `[dependencies]`; no existing secure hash, entropy, or HTTPS facility was found. Secure salted hashing and API transport remain blocked; no dependencies or insecure fallbacks were added.
- Regression coverage verifies pending-layer blocking, archived browsing, non-switchability, address preservation, repeated Lock-in segments, and storage roundtrip. Focused Lock-in tests pass. `cargo check -p lotus-core` and `cargo test -p lotus-core` pass (224 unit, 2 edge, 7 vector-raster; 0 failures). The test run reports one pre-existing unused-`Result` warning in the cursor reload test. `git diff --check` passes.
- Changed source/test files: `crates/lotus-core/src/app/mod.rs`, `crates/lotus-core/src/app/tests.rs`, `crates/lotus-core/src/model/mod.rs`, `crates/lotus-core/src/model/workbook.rs`, `crates/lotus-core/src/storage/mod.rs`, `crates/lotus-core/src/storage/reader.rs`, `crates/lotus-core/src/storage/writer.rs`, `crates/lotus-core/src/tui/menu.rs`, and `crates/lotus-core/src/zlayer/mod.rs`.
- Byte-for-byte pre-edit backups are in `C:\Users\Poop\.copilot\session-state\4db36d75-21b8-48f3-8fb9-886c315c4085\files\backups\`; all hashes below were reverified with SHA-256:
  - `app-mod.rs.lockin-20261130.bak` — `A0CF915B25276A6B6720D84830BC6F5FBD8544D973BF6AD74FF425A9922E57A5`
  - `app-tests.rs.lockin-20261130.bak` — `CAE782478F17B8AD391C57212DC74FC9C1F8A427ABA74FF1FFB51EFB03D971AE`
  - `model-mod.rs.lockin-20261130.bak` — `C634472EF2D728EEE8A4796788EAA800BB0DD7FAFF91D7C0193A30748367ED21`
  - `workbook.rs.lockin-20261130.bak` — `EB294444B046F98B0B1D5E9D1AA245CF5AF0217341BC4B4B7D9164FCA6D7D223`
  - `storage-mod.rs.lockin-20261130.bak` — `F9F1F9BF9C190EB653420B7AD33CD3EF7D1EA4E88EA7C2F11CE5B523565354B1`
  - `reader.rs.lockin-20261130.bak` — `89BF1D1F477DB2A5AAF413A89C267F0A7D2A96CA86CE8C3379FB997440E14F99`
  - `writer.rs.lockin-20261130.bak` — `7ACBEC1339D7120B46D4056846714A70FC52470C776FC4EC733161668A0503A0`
  - `menu.rs.lockin-20261130.bak` — `A4DE32082442001AF844726B4FA0FCC46C25E82811829B1673BA69AA95DA8077`
  - `zlayer-mod.rs.lockin-20261130.bak` — `C04C64368062F95701B6B4954533BDC1A41370054177FEAAD57E57D97DE057E8`
  - `design.md.lockin-20261130.bak` — `4949D35E60267AD62DBDF4AC0522FF537C3F6C4C59A1DD11B8793EEC0A58D027`
