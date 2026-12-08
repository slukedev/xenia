# Vendored matrix-sdk and matrix-sdk-search

`matrix-sdk` and `matrix-sdk-search` 0.20.0, copied from crates.io with one change: search
indexing no longer blocks the async runtime. The workspace's `[patch.crates-io]` points every
dependency on them here.

| Crate               | Version | Upstream                                                        |
| ------------------- | ------- | --------------------------------------------------------------- |
| `matrix-sdk`        | 0.20.0  | matrix-rust-sdk `crates/matrix-sdk`, commit `bc1c5da3fbd63c4e9eaa8679bb60c36a8ec58c3b` |
| `matrix-sdk-search` | 0.20.0  | matrix-rust-sdk `crates/matrix-sdk-search`, same release        |

Only `src/`, `build.rs`, `Cargo.toml` and `README.md` were copied (no tests, changelog or
lock file), and the `[[test]]` target for the missing `tests/` was dropped from
`matrix-sdk/Cargo.toml`. `xenia.patch` (next to this file) is the whole change against the
published crates: apply it with `patch -p1` from `third_party/` to a fresh copy.

## The change

In 0.20.0 the event cache's indexing task commits each batch with tantivy on a Tokio worker
thread, holding the client's search index lock: every commit (and the wait for its merges)
stalls a worker, and every search waits behind it. Each batch also builds a new `IndexWriter`
with a thread per core, four merge threads and a 50 MB arena. With many accounts syncing at
once this stalled the whole runtime for minutes and peaked near a hundred threads; it is also
where iOS killed the app for holding a file lock while suspended.

- `matrix-sdk-search`: a `RoomIndex` writes through `&self` (the uncommitted batch is behind a
  lock), so one open index serves writes and searches at once. A writer has one indexing
  thread, one merge thread and tantivy's minimum arena (15 MB).
- `matrix-sdk`, `search_index`: the open indexes are an `Arc<RoomIndex>` map behind a short
  lock; a separate async lock (what `SearchIndex::lock` returns) is held for a whole write.
  Writes and searches run in `spawn_blocking`, never on a worker. At most two writes run at
  once across all clients, and at most four indexes open at once before a global search.
  Searches and opens share a read lock that `SearchIndex::clear` takes for writing, so a search
  never reopens or creates an index while its files are deleted. `SearchIndex::new` takes only
  the store kind.
- `matrix-sdk`, `event_cache::tasks::search_indexing_task`: updates arriving within 250 ms are
  gathered per room, so a busy room is committed once for all of them.
- `matrix-sdk`, `latest_events`: "Room is unknown" is a debug message, not an error: the event
  cache sees rooms before the client knows them, hundreds of times on a first sync.

Report upstream and drop this directory once a release has the same.
