# Where Sui spends less time

[Overview](../README.md) · [Architecture](../DESIGN.md) · [Run the fixtures](../tests/perf.rs)

The measurements below cover two CPU-bound operations in Sui. Model inference, provider queues, network calls, builds and tests are outside these timings. There is no end-to-end speed multiplier implied here.

| Fixture | Baseline | Updated | Ratio |
| --- | ---: | ---: | ---: |
| Rebuild transcript rows, 80 columns | 3.595 ms/frame | 0.329 ms/frame | 10.9× |
| Rebuild transcript rows, 120 columns | 3.774 ms/frame | 0.313 ms/frame | 12.1× |
| Fingerprint and estimate a growing history, 100 turns | 28.549 ms | 0.586 ms | 48.7× |

## Terminal layout

`transcript_rows_cost` builds three completed groups with 90 tool calls and 90,000 ASCII answer characters, then adds 500 streaming fragments. The clock covers rebuilding the rows 20 times per sample. The 80- and 120-column outputs had 720 and 685 rows respectively in both builds. The updated path avoids redundant cleaning and allocations for plain text and iterates over slices as needed. Unicode still uses grapheme-aware wrapping. These ASCII results cannot predict the speed of a multilingual transcript.

The baseline binary came from `0c8d39a` (0.12.11). The other binary used the optimized layout in the 0.20.0 development branch. Seven samples per binary ran on one CPU, alternating which binary ran first. Median time per frame is shown above, before terminal painting or I/O.

## Conversation history

`incremental_history_cost` compares the reference full scan with a reusable prefix in the same process. Each turn appends one user message, one assistant response and a 4,200-byte tool result. The benchmark times the combined token estimate and request fingerprint, summed across 100 turns. It asserts exact equality with the reference on each turn. The median covers seven samples.

The optimization reuses the stable prefix as new messages arrive. Compaction resets it. This is local bookkeeping. Actual provider cache reads, writes and costs continue to come from provider telemetry where available.

## Reproduce

The recorded run used Linux x86-64 on an Intel Core i9-12900HK, Rust 1.97.1, logical CPU 5, release optimizations, LTO off and 16 codegen units. Use a CPU available on your machine. On macOS omit `taskset -c 5`.

```sh
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
taskset -c 5 cargo test --release --locked --test perf transcript_rows_cost -- --nocapture --test-threads=1
taskset -c 5 cargo test --release --locked --lib incremental_history_cost -- --nocapture --test-threads=1
```

Run the first command against both revisions for the layout comparison. The second fixture is included in 0.20.0. Use the times printed by the tests, excluding compilation and test startup. CPU frequency, scheduling and system load affect the results.

<details>
<summary>Individual timings in milliseconds</summary>

| Sample | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 80 columns, baseline | 3.372 | 3.661 | 4.614 | 3.847 | 3.595 | 3.394 | 3.386 |
| 80 columns, updated | 0.430 | 0.428 | 0.329 | 0.319 | 0.313 | 0.316 | 0.334 |
| 120 columns, baseline | 3.964 | 3.774 | 3.206 | 3.941 | 3.140 | 3.247 | 4.071 |
| 120 columns, updated | 0.412 | 0.427 | 0.313 | 0.294 | 0.297 | 0.320 | 0.334 |
| Full scan | 33.090 | 29.784 | 30.070 | 25.042 | 26.106 | 28.549 | 27.486 |
| Incremental | 0.673 | 0.617 | 0.609 | 0.527 | 0.513 | 0.586 | 0.578 |

</details>
