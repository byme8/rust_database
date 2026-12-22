# Thread Browser

Open the macOS app from the repository root with `open "demo/target/Thread Browser.app"`. It defaults to the larger local database. Alternatively run `cargo run --manifest-path demo/Cargo.toml -- demo/inbox.redb` for the smaller database. Several windows, or a window and the benchmark, can use the same file at once.

The first launch on a file generated before the current format upgrades it in place, which took about 2 s and 1 GB of extra disk space for the larger file. Copy the file first if you want to keep the old format, because an older build cannot open it afterwards.

The left pane starts with the 20 most recently updated active threads. **Include settled** merges in settled threads and returns to page one. Select a row to open the conversation at its latest reply. Scroll up to read earlier messages and use **Jump to latest** to return. The virtual list fetches six-message pages as needed and keeps up to three decoded pages per open conversation. Expand a diagnostic trace inline. Write in the box below the conversation and press Enter to reply, which moves the thread to the top. **Settle** and **Reopen** move a thread between the two lists. Changes made by another window appear within about a second. Times are relative to fixture generation. The status bar shows elapsed data loading time for the last action, excluding drawing.

## Reproduce

The workload crate needs the database only. The UI additionally uses the adjacent nobs/apps/crates/ui-kit-gpui checkout and its pinned GPUI revision. The bundle is for local development and uses the build checkout's large.redb by default. The two generated files are ignored by Git. Generate only missing fixtures. The importer refuses to replace an existing file.

```sh
cargo build --release --locked --manifest-path demo/workload/Cargo.toml
demo/workload/target/release/thread-workload demo/inbox.redb 16384
demo/workload/target/release/thread-workload demo/large.redb 32768
demo/build-app.sh
open "demo/target/Thread Browser.app"
```

Omit the count to benchmark an existing file. Run the two suites with `cargo test --manifest-path demo/Cargo.toml` and `cargo test --release --manifest-path demo/workload/Cargo.toml`.

## Measured workflow

These are generated engineering discussions. The measurements were taken on the original read-only fixtures, before replies and the format upgrade were added. No private conversations were used. Diagnostic trace text accounts for most bytes. The database stores a compact activity projection and six-message transcript chunks. Imported activity keys combine reverse last-reply time with a thread ID tie-breaker. Active and settled records occupy separate indexed groups. A page reads at most 21 candidate keys per selected group, merges them in order and resolves at most 20 summaries. The underlying peer may cache 64 IDs per page. Previous pages reuse saved cursors. This measures local embedded reads. It does not measure replies, remote transfers or rendering time.

| Fixture | Threads | Active | Settled | Messages | Text + traces | File bytes |
|---|---:|---:|---:|---:|---:|---:|
| inbox | 16,384 | 492 | 15,892 | 327,672 | 1.03 GiB | 2,155,876,352 |
| large | 32,768 | 983 | 31,785 | 655,352 | 2.06 GiB | 3,278,376,960 |

Release CLI measurements on the local Mac, 16 MiB redb page cache and 16 MiB peer cache. The OS file cache was not flushed. Opening the larger database took 10.28 ms in this run and reading its first active page took 0.31 ms. The development GUI reported 447.93 ms for open plus first page and conversation in a separate launch. These are individual observations under different conditions.

| Operation, 100 samples | inbox median / p95 (µs) | large median / p95 (µs) |
|---|---:|---:|
| Browse 20 summaries with settled included | 265.0 / 361.4 | 226.6 / 258.5 |
| Read newest six messages | 26.8 / 48.9 | 24.7 / 39.8 |
| Read previous six messages | 24.0 / 48.5 | 21.0 / 44.2 |
| Return to first active page | 14.8 / 20.3 | 12.2 / 14.0 |
| Reopen first mixed page | 14.9 / 20.5 | 12.2 / 13.8 |

The benchmark walks consecutive mixed pages and reads two chunks of the first conversation on each page. Both filter toggles revisit cached first pages. The 100 cycles used about 5.14 MiB of peer cache payload in each fixture. This excludes allocator overhead, redb and OS caches. The timings are local observations and do not establish that larger databases are faster.
