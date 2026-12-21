# 0027: Use optimized calculators and retain the pinned Rust oracle

**Status:** Accepted

Use the optimized UTF-8 decoder and four ruleset difficulty engines in
production. Full calculation, progressive calculation, and performance without
retained attributes use the same difficulty engine. Continue using the pinned
forks for shared model and performance operations and for inputs requiring
their fallback paths.
Without retained attributes, `performance()` and `performance_data()` honor
`passed_objects` when calculating the difficulty used for the score.

The in-tree rosu-map and rosu-pp forks remain the reference oracle. Every
calculator forward-port must update the affected fork and its corresponding
optimized implementation together. Update `SOURCE_PORTS`, provenance pins,
and release notices when the attributed source changes. Do not rewrite the
historical external oracle manifest to match the new implementations.

Run the `vosu-pp` differential tests for decoder behavior, full and partial
difficulty, every source-object prefix, rewind, strains, and performance on
native and converted maps. Run them in both debug and release: optimized
floating-point code has differed even when debug results matched. Compare
non-NaN results bit-for-bit, including signed zero. NaN is its own category
because its payload is platform-unspecified.

The forks add source stepping that rosu-pp does not have: a step advances the
skills up to its object's end time. A slider or long note can outlast the
objects after it, so a batch advances to the latest end time among its objects,
and the last step, any sequence of batches and the full calculation agree. For
every map, compare that result with the fork's own one-pass
`Difficulty::calculate`, which does not use source stepping, as well as single
steps at every prefix.

These tests give both engines the same input, so they cannot notice a wrong
input. What the facade passes in, such as values changed by mods, is held to
osu!'s own calculators in `crates/vosu-pp/tests/mod_vectors.rs` and to the fork
applying the mods on its own.

CI and the local gates run the calculator library tests in release on Linux and
native Windows, including the engine, cache, and decoder tests:

```sh
cargo nextest run --locked -p vosu-pp --all-features --release --lib
```

The existing golden and external oracle vectors still guard the public
compatibility contract. See the [provenance audit](../provenance-audit.md#optimized-calculator-source-ports)
for source and license records.
