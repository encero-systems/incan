# Storage layout benchmarks

The four layouts publish and verify the same composed records. Each record has its own file, line, and column, even when it shares application values or compiler operands with other records. The repeated corpus has two initial bodies, one for each kind. The distinct corpus gives every row its own body. Every layout uses the same disk-backed `std.db` frame family and current-revision retention policy.

| Layout | Live representation | Checkpoint frames |
| --- | --- | --- |
| `owned-typed` | Each row owns its complete typed value. | One Crumb row per logical row. |
| `shared-typed` | Each row owns an inline header and selects a shared typed body. | One header per row and one Crumb body per live body identity. |
| `encoded` | Each row retains one complete Crumb buffer. Each value read reconstructs the row. | One Crumb row per logical row. |
| `hybrid` | Each row owns an inline header and selects a shared Crumb buffer. Each value read reconstructs the body. | One header per row and one Crumb body per live body identity. |

Each case starts with 128 rows. The fresh case closes the writer's store, releases every live layout buffer, and opens an independent store to read and verify all rows. The warm case verifies the same rows while the original layout is open. The edits case performs 128 batches of eight replacements, verifies each batch against its new values, and reopens the store to check the final 128 rows. Payload versions alternate on edit, so the shared layouts have to retire bodies when the last row selecting them changes.

## Run the counts

From the repository root, use the installed toolchain and build the executable once into a dedicated output directory.

```console
incan build workspaces/benchmarks/storage/run.incn target/storage-benchmark --profile release
target/storage-benchmark/__incan_loaf_* > benchmark-counts.tsv
```

The executable returns a nonzero status if it cannot complete a case or if any read disagrees with the expected record. It emits one TSV row after each successful case. Run a single case by passing a layout from the table, a corpus (`repeated` or `distinct`), and a workload (`fresh`, `warm`, or `edits`).

## Time the same cases

Use the already built executable with the host's `time` command. Run the entire comparison to measure the complete matrix, or pass one layout, corpus, and workload to get a separate process measurement for that case.

```console
/usr/bin/time -p target/storage-benchmark/__incan_loaf_* > benchmark-counts.tsv
/usr/bin/time -p target/storage-benchmark/__incan_loaf_* shared-typed repeated fresh
```

Keep the executable, host, filesystem, temporary-directory placement, and iteration parameters fixed for the comparison. Record the command, toolchain identity, host, output counts, and elapsed time. Each process measurement includes checkpoint creation, verification, file-length inspection, and cleanup. A freshly acquired store has empty layout state and incurs database projection reads. The operating system can still cache files from checkpoint creation.

## Interpret the counts

- `values_written` and `values_read` count logical program values. A split row can write or load multiple checkpoint frames. Checkpoint counters count application frame puts and projected reads and their payload bytes.
- `allocations` counts newly owned payload buffers created by explicit typed copies, encoding, decoding of a body, or a binary projection copy. `copies` and `copied_bytes` count explicit deep copies at those boundaries. `encodes` and `decodes` count Crumb operations initiated by the layout. Allocation, copy, validation, and encoding work inside the common database and codec implementations falls outside these counts.
- `stored_bytes` is the sum of the current application frame payload lengths. `disk_file_bytes` sums regular-file lengths under the store, including database metadata and retained storage. File lengths do not measure blocks allocated by the filesystem.
- `peak_held_bytes` is the high-water mark of accounted inline values and owned payload buffers. Typed integers are charged eight bytes and encoded buffers use their exact lengths. `final_held_bytes` is the same accounting after the verification pass. Caller inputs, map capacity, ownership handles, codec scratch, allocator overhead, and operating-system caches are outside this memory accounting.

The counts characterize these four representations and this input and edit pattern. The cases use deterministic body coordinates and point reads. General interning, query planning, broader access patterns, allocator overhead, and storage devices can change the relative costs.
