# Snapshot storage

Every fetched body is kept in the object store (`objstore`, Garage, through the `object_store` crate; ADR G-03) so that a claim can always be checked against exactly what was fetched.

## Objects

| Key | Content | Written by |
|---|---|---|
| `sha256/<h[0:2]>/<h[2:4]>/<h>.zst` | Raw response body, zstd-compressed. `h` is the hex SHA-256 of the **uncompressed** body and equals `source_doc.content_hash`. | fetch layer |
| `meta/<doc_id>.json` | Sidecar: requested URL, final URL, redirect chain, status, selected response headers (`Date`, `Content-Type`, `ETag`, `Last-Modified`, `X-Robots-Tag`, `Content-Language`), access basis, robots.txt hash in force, `rendered` flag, uploader for manual uploads | fetch layer |
| `parsed/<doc_id>.json.zst` | Text blocks from `doc.parse` (see [connector-trait.md](connector-trait.md)) | `doc.parse` |

Bucket: `snapshots` for the first two. `parsed/` objects are derived data and go in a separate bucket `derived` so they can be dropped and rebuilt (requested addition to the bucket list in `01`).

Properties:

- **Content-addressed.** The same body from two URLs or two fetches is stored once. `PUT` is skipped when `HEAD` finds the key.
- **Verifiable.** Any reader decompresses and compares the hash with `source_doc.content_hash`; a mismatch is an integrity alert and the document is not used.
- **Immutable.** Objects are never overwritten.

## Compression

zstd level 9, no dictionary, long-distance matching off. HTML compresses about 5–8×; measured ratios are recorded per connector in `bb_snapshot_ratio`. Bodies under 256 bytes are still stored as objects (simplicity beats the saving).

Format note: plain compressed bodies plus a JSON sidecar, not WARC (ADR I-04).

## Size estimate

| Class | Count (year 1) | Avg compressed | Total |
|---|---|---|---|
| Metal Archives pages | ~600k | 12 KB | ~7 GB |
| Wikipedia HTML | ~300k | 40 KB | ~12 GB |
| News and watchdog articles | ~300k | 60 KB | ~18 GB |
| API JSON (MusicBrainz, Discogs, Last.fm, Bluesky) | ~500k | 4 KB | ~2 GB |
| Re-fetched versions | +50% | | ~20 GB |
| PDFs | ~5k | 1 MB | ~5 GB |

About 65 GB in the first year, far below the 1 TB cap. The cap and the eviction job exist so that growth has a defined ceiling, not because the ceiling is expected to be reached soon.

## Pinning

`source_doc.pinned = true` once any claim cites the document. It is set by `04` in the same transaction that inserts the claim, and is never cleared automatically. A pinned document, its chunks and its snapshot are never evicted, for as long as the row exists.

Unpinning is a deliberate act with an audit entry (for example after an erasure request that removes the citing claims; procedure in `../08-ops-legal-trust/legal-and-privacy.md`).

## Eviction

Job `maint.snapshot_evict`, daily.

```mermaid
flowchart TB
  a["used = Σ snapshot_bytes over distinct content_hash"] --> b{"used > 900 GB<br/>(high-water, 90% of cap)?"}
  b -->|no| z["done"]
  b -->|yes| c["select candidates in eviction order, batch 1,000"]
  c --> d["tx: re-check NOT pinned, not in a recent run → delete source_doc rows<br/>(chunks, mentions cascade)"]
  d --> e["delete object if no other source_doc has the hash<br/>delete meta/ and parsed/ objects"]
  e --> f{"used < 850 GB (low-water)?"}
  f -->|no| c
  f -->|yes| z
```

Eviction order (first evicted first):

1. Unpinned rows with `is_latest = false` (superseded versions), oldest `fetched_at` first.
2. Unpinned latest rows whose parse produced no text and no records (`parse_status = skipped`).
3. Unpinned latest rows of entities with effective tier T0 or none, by ascending `entity.crawl_priority`, then oldest `fetched_at`.
4. Nothing else. If the low-water mark cannot be reached with classes 1–3, the job stops and raises an alert; pinned data and documents of T1–T4 entities are not evicted to make room.

Guards:

- A row is skipped if any of its chunks appears in `run_chunk` for an `analysis_run` that is not `done`/`failed`, or that finished in the last 24 hours. That closes the race in which analysis is about to cite a chunk.
- The delete transaction re-reads `pinned` under `FOR UPDATE SKIP LOCKED`.
- If `04` nevertheless tries to cite a deleted chunk, the claim insert fails on its foreign key and that claim is dropped with a logged warning; the next run re-fetches.

An evicted document can be re-fetched; `crawl_state` keeps its row, so the scheduler knows the page existed.

Independently of the cap, `maint.disk_guard` (in `01`) pauses the `fetch` queue above 90% disk usage.

## Garbage collection

Job `maint.snapshot_gc`, weekly:

| Check | Action |
|---|---|
| Object under `sha256/` with no `source_doc.content_hash` and older than 48 h | Delete (orphan from a failed transaction) |
| `source_doc.snapshot_key` with no object | Integrity alert; row marked `parse_status = failed`; pinned rows are restored from backup |
| `meta/` or `parsed/` object with no `source_doc` | Delete |
| Sample of 1,000 objects | Decompress and verify hash |

## Access

| Reader | What | How |
|---|---|---|
| worker (`doc.parse`, `03`, reparse) | Body, parsed blocks | Direct `object_store` read |
| Admin console (claim-vs-snapshot view) | Body rendered inert | `bb-api` admin route streams the decompressed body with `Content-Security-Policy: sandbox`, `Content-Disposition: inline`, scripts stripped; never from the object store directly |
| Public site ("archived snapshot" link on a cited claim) | Depends on the source's licence and `noarchive` signal | Decision belongs to `06`/`08`. This section supplies the facts in the sidecar: access basis, `X-Robots-Tag`, licence class of the source. Default proposed: public snapshot for open-licence sources (Wikipedia, MusicBrainz, Wikidata, Discogs CC0), and for other sources a quote, the original URL and a third-party archive link, with our copy available to reviewers and on legal request. |

No presigned URLs are issued; the object store is not reachable from the edge network.

## Backup

The `snapshots` bucket is in the nightly off-box backup. Pinned objects are the part that cannot be re-fetched and must be restorable; the restore drill in `../08-ops-legal-trust/backup-dr.md` checks a sample of pinned snapshots by hash. The `derived` bucket is not backed up.
