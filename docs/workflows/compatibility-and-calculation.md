---
type: Compatibility Workflow
title: vosu compatibility and calculation workflows
description: Guide to preserving vosu’s HTTP/WebSocket schemas, precise state, selected-field subscriptions, live calculation, legacy calculation, and parity evidence.
resource: src/api/snapshot.rs
tags: [compatibility, api, websocket, calculation, parity]
---

# Compatibility and calculation workflows

## Public projections

The four legacy wire schemas are ordinary bundled bus projections. Capture one authorized immutable selection before decoding adapter-owned views; do not add root-owned game DTOs, independent focused reads or typed snapshot side channels.

WebSocket hubs retain schema-local latest-only delivery and separate control replies from state-frame accounting. API v1 owns pointer subscriptions and independent demand; the retired selected-field v2 endpoint does not upgrade or fall through.

Internally the reducer retains aggregate, press, and release hit-error streams; lazer mania hold aggregates can reclassify a prior press through `release_correction`. Those source facts do not authorize extra legacy wire fields. Adapter DTO, direct and filtered writers obey the exact ADR 0021 removal inventory while preserving legitimate upstream hit-error arrays (`crates/vosu-osu-state/src/bundle/`, `tests/state_api_compat.rs`).

osu!stable mania classification (`StableManiaHitErrorState` in `src/state/bundle/gameplay.rs`) matches each error to an unused map judgement whose target plus the error equals an unused replay key transition in the same lane (lanes reversed under Mirror). Only the judgement time is monotonic: stable records same-millisecond judgements in input order, not object order. An error without a match waits at most `STABLE_MANIA_MATCH_GRACE_MS` of replay time or `STABLE_MANIA_MATCH_MAX_WAIT` of wall time and is then published as a press, so one unexplained error can never withhold the rest of the play. The stable reader reads a .NET list's size before its items pointer, because a growing list publishes the new array before the new size.

Opt-in `ENABLE_MANIA_KEY_HIT_ERRORS` adds `keyHitErrors` only to v2 play and precise payloads. Known columns are appended incrementally, after Mirror, and cleared with the existing arrays. Stable unmatched/fallback, Random and converted-map errors have no trustworthy column and are excluded. Lazer's optional `ManiaHitObject.column` offset locates its inline `HitObjectProperty<int>`: the reference at +0 supplies `Bindable<int>.value` (+0x40, matching existing bindable readers), or when null the backing value at +8 supplies the column. Hold-release corrections move the existing per-column entry rather than duplicating it. A zero asset placeholder disables column reads until measured; never interpret zero as an object field offset. The inline-layout constants also need live confirmation against the selected runtime.

Opt-in `ENABLE_HIT_OFFSETS` (default false) adds `play.hitOffsets` to regular v2 and `hitOffsets` to precise v2 only. Disabled payloads omit the field, and polling skips stable spatial replay/map matching and lazer HitEvent position/HitObjectProperty reads. Enabling during an attempt records subsequent hits without backfilling. The flat triples contain standard circle/slider-head cursor offsets and matching timing errors; `keys.all` and catch `catcher` remain independent.

## Precise state

Precise polling has its own cadence and latest-only capture slot. The additive precise keypress object reports active mode, ordered logical keys, press state/counts, and nullable edge timestamps. Lazer timestamps only sampled edges; a count jump must not fabricate timestamps. Stable `keys.all` uses a reducer-owned replay-frame cursor, counts retained down-edges, and timestamps transitions at frame time. It does not replace the legacy in-game-overlay projection. The reader bounds preloaded replay capture by the current play clock before applying rolling retention; expiry resynchronises at the first available state without recounting a held input. See the [ruleset mapping and limitations](../v2/state-schema.md#keys-vosuosukeys). Changes should be checked across memory readers, models, reducer state, API builders, WebSocket projection, tests, and the `tools/input-validation` harness.

On Windows, each active instance's worker clock holds a balanced 1 ms multimedia
timer-resolution request for its lifetime. No request is held solely because the
daemon is running without clients. This keeps the precise worker's timed waits
from inheriting the coarse default Windows timer quantum.

Stable v2 `session.playTime` is the client session clock, not beatmap playback
time. The memory reader follows the clock instruction's address operand, and the
regular reducer publishes that clock even when a newer precise sample owns the
playback time. Updating the session clock must not roll back precise state.

## Calculation contracts

Live calculation is state-driven: beatmap readiness, parsing/cache state, gameplay progression, and result updates flow through `src/calculation/` and the `crates/vosu-pp` Rust facade (with `rosu-map-api` and `rosu-pp-api` workspace members). Results are accepted only when state keys and calculation generations still match. The HTTP calculation endpoint is a distinct legacy rosu-pp-compatible builder that accepts query parameters and must preserve its setter/order semantics. Sharing the live contract with the endpoint would change compatibility behavior.

V2 beatmap stats expose `hitWindow` when a map is parsed. It contains the optional numeric judgement fields `miss`, `meh`, `ok`, `good`, `great`, and `perfect`; unsupported judgements are omitted. Values are maximum absolute timing errors in milliseconds after the active clock rate is applied. An unparsed/missing map serializes an empty object. Catch publishes all six judgements as zero, matching upstream's `EmptyHitWindows`, while `stars.hitWindow` is absent. Do not describe catch's spatial catcher width as a timing window (`src/api/v2/builders.rs`, `crates/vosu-pp/src/hit_windows.rs`, `src/model/api/v2.rs`).

Beatmap maximum combo comes from difficulty attributes across v1, v2, and
StreamCompanion. In mania it includes hold-duration ticks; it must not be
replaced by the maximum score's hit-result count.

JSON number formatting is shared across v1, stream companion, v2, and runtime projection writers through `src/model/root/helpers.rs::write_js_json_number`. The formatter writes finite ECMAScript-compatible numbers directly to the output, emits `null` for non-finite values, normalizes signed zero to `0`, and avoids the former temporary `String` allocation; boundary tests in `src/model/root/tests.rs` cover the representation thresholds and special values. Preserve this helper when changing serializers rather than reintroducing per-value allocation.

Pinned calculator, map-parser, and osu! framework revisions are declared in `Cargo.toml` metadata and evidenced under `tools/oracle/`, `crates/vosu-pp/rosu-map-api/`, and `crates/vosu-pp/rosu-pp-api/`. Treat these pinned API forks and their licenses/source mappings as provenance rather than ordinary application code.

## Upstream tosu 4.25.0 → 2359305 coverage

vosu tracks the native Rust-relevant behavior from this upstream range, not the
Electron application wholesale. Implemented coverage includes the max-achievable
and full-combo score/accuracy helpers; per-object nested tick-score metadata;
graph bounds based on visible objects; mode-aware v2 `hitWindow` timing fields
with clock rate applied to temporal windows (Catch reports zeros); and
native multiplayer room reading/reduction/API projection, including optional
`avatarUrl`. StreamCompanion output includes normalized token arrays and
ScoreV2 state/simulation support. Stable falsey settings are preserved, and
stable/relax score simulation and UR use the corrected sum-of-squares method
with dynamic clock rate. These describe implemented Rust behavior, not a claim
of complete behavioral or live parity with upstream.

The range also contains Electron packaging, updater/UI/overlay, CI and
repository-maintenance changes that do not apply to vosu's daemon contract.
vosu has no daemon Node/.NET dependency and does not port the Electron overlay.
The offset generator is a separate explicit maintainer/user tool; its bundled
runtime is not a daemon dependency.

Live compatibility still requires the native live-reader checks against the
supported client/runtime matrix. No live interactive parity result is asserted
here; offsets provenance or fixture/calculator evidence alone is not live
verification. The current calculator oracle fixture is generated against
`osu-pp-calculator` 0.6.1 (`323bc04198b256b5a00f4e63c5c4cbb506f43cc5`),
as pinned in `tools/oracle/oracle-lock.json`. The calculator diff manifest retains
baseline source pins and maintained replay coverage. Its obsolete untyped
`convert(99)` assertion was removed: Rust conversion accepts a typed `Ruleset`,
not the JavaScript wrapper's invalid-number fallback. `reference/lazer-calculator`,
historical osu inputs, and external C# test evidence remain baseline artifacts,
not evidence of current native execution.

## Verification workflow

Use targeted compatibility tests to gate changes to observable state or wire timing. Live parity is an optional diagnostic for suspected divergence from upstream ([ADR 0011](../decisions/0011-live-parity-optional.md)). `tools/live-parity/run.py` validates strict configuration, attested processes/sockets, pinned artifacts, and the menu → active play → paused → result → close lifecycle. It compares vosu against the pinned upstream reference for the declared Windows stable/lazer and Linux lazer matrix.

Active v1/v2 observations are matched in receipt order within the same state
and confirmed retry segment. Matching first maximizes one-to-one reference
coverage, then minimizes total beatmap-clock skew, then receipt-time skew.
This prevents extra vosu frames from biasing pairs toward the oldest eligible
frame without consuming observations needed by later reference frames.
The fixed 300 ms window, payload comparators, and unmatched-reference failures
remain unchanged; neither clock agreement nor a denser stream waives coverage.

vosu 2.0 adapter wire compatibility has two committed goldens. The source
oracle under `tests/fixtures/oracle/` is the projection golden. M4b's
behavioral goldens under `tests/fixtures/upstream/<pin>/` record the pinned
upstream daemon's statuses, headers, error bodies, file routes, legacy
calculation and WebSocket handshakes and frames, and `adapter_golden` replays
their vosu bus dumps through the real routes
(`cargo test --locked --features test-harness --test adapter_golden`). The
[golden contract](../../tests/fixtures/upstream/GOLDEN_CONTRACT.md) fixes
capture authority, the closed normalization list, the header set, divergence
rules, size budgets, data/licensing and pin policy. Fix a golden mismatch in
the owning adapter or core module; never regenerate an expected value from
vosu output, widen normalization to hide it, or subtract it without an
approved ledger row.

The projection oracle sends its synthetic global seed through the pinned
upstream regular update before building legacy payloads. In v2, the first
play-clock comparison starts from zero. Lazer's empty skin-folder echo is
normalized by that update, while the saved raw input and the osu! plugin's
actual pause flag remain unchanged. The adjacent clock samples are private
osu! plugin facts and do not appear in API v1 or legacy adapter payloads.

To regenerate this corpus, install the pinned upstream checkout's locked
dependencies and use its TypeScript loader with its own `tsconfig.json`.
Set `reference_package` to the upstream daemon package directory inside
the pinned checkout. The generator verifies both source revisions and the
calculator tree:

```sh
export TSX_TSCONFIG_PATH="$reference_package/tsconfig.json"
loader=$(node -p \
  'require("node:module").createRequire(process.argv[1]).resolve("tsx")' \
  "$reference_package/package.json")
node --import "$loader" tools/oracle/generate.ts \
  --source "$reference" --calculator-source "$calculator" \
  --out tests/fixtures/oracle
```

The [testing and verification guide](../testing/verification.md) is the verification owner for commands and evidence interpretation. The [runtime architecture](../architecture/overview.md) explains why atomic snapshots and generation checks are non-negotiable.
