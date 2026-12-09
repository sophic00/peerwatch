---
tier: design
---

# Storage — RAM Hot Tier & Crash-Safe Segment Persistence

Peers cache segments to **play**, **re-upload**, and **resume** across
restarts. Native daemons can cache full films on disk (up to an LRU cap);
browser tabs operate as sliding-window partial seeders over RAM + OPFS.

---

## 1. Key principles: RAM-first serving & persisted leaf hashes

Every incoming 32 KiB block is Merkle-verified in RAM against `segment_root`
before touching any storage tier:

- **Live serving (fast path)**: the moment a block verifies in RAM, `pw-core`
  may advertise it in `AVAILABILITY.frontier` and serve it to requesting peers
  immediately — **zero disk `fsync` latency in the swarm fan-out path**.
- **Persisted/cached segment leaf hashes (single-read Merkle proofs)**: once
  all blocks of a segment verify in RAM, `pw-core` persists the segment's
  BLAKE3 leaf hashes (`32 B × block_count`, e.g., ~4 KiB for a 4 MB 1080p
  segment or ~10 KiB for a 10 MB 4K segment) alongside the segment bytes and
  keeps hot leaf trees cached in RAM. Serving any block from disk or OPFS
  builds its Merkle proof with a **single 32 KiB read** instead of re-reading
  and re-hashing an entire 4–10 MiB segment.
- **Crash-safe durable persistence**: `pw-core` emits `Command::PersistSegment
  { stream, seg, bytes, leaf_hashes }`. Durable visibility is only acknowledged
  (`Event::SegmentDurable`) after data + leaf hashes are atomically flushed to
  storage, so a power failure loses at most unflushed RAM segments and can
  never expose partial or corrupted segments on restart.

---

## 2. Native storage (`pw-node`)

### 2.1 Atomic per-segment on-disk layout

Native daemons store each segment as an **atomic per-segment file pair** (no
monolithic pack compaction, no write-ahead journal replay overhead):

```
$XDG_CACHE_HOME/peerwatch/<stream_id>/
├── manifest.head.cbor        # signed ManifestHead + subtitles
├── manifest.chunks/          # 32 KiB chunk files (~4 files for 2 h film)
└── segments/
    ├── seg_000000.bin        # segment bytes (write tmp -> fsync -> rename)
    ├── seg_000000.leaves     # persisted BLAKE3 leaf hashes (32 B * block_count)
    └── ...
```

Write protocol:
1. Write segment bytes and leaf hashes to temporary files (`*.tmp`), call
   `fdatasync` on each, atomically `rename` to `seg_<id>.leaves` then
   `seg_<id>.bin`, and `fsync` the directory.
2. **Zero-compaction crash safety**: a segment is durable iff both
   `seg_<id>.bin` and `seg_<id>.leaves` exist at their final names with
   expected lengths; stray `*.tmp` files are deleted cleanly on startup.
3. **Instant LRU space reclamation**: reclaiming space under the 20 GiB LRU cap
   is an immediate `unlink()` of old segment files — zero pack fragmentation or
   background compaction needed.

After `MANIFEST_FINAL`, an optional `<content_id>` alias allows instant
deduplication if the same finalized stream is re-shared later.

### 2.2 Local Web UI segment serving

`pw-node`'s authenticated `127.0.0.1` server serves `GET /media/<stream>/<seg>`
to the local browser's MSE adapter directly from the RAM hot tier first and
`segments/seg_<id>.bin` second — zero byte-range prefix-sum mapping required.

### 2.3 Eviction and scrubbing

- Global LRU cap defaults to **20 GiB** (configurable, with stream pinning),
  enforced with instant per-segment file deletion.
- Active host/playing streams are never evicted while in use.
- Startup scans finalized segment files (cleaning any orphaned `*.tmp` files),
  spot-checks random segments against `segment_root`, and runs a low-priority
  background scrub; any corrupted segment is invalidated (`unlink`) and
  re-fetched.

---

## 3. Browser storage (`pw-wasm`)

Browsers provide two tiers inside the Worker:

1. **Hot tier (RAM LRU, ~128–256 MiB)**: holds verified frontier blocks,
   completed segments around `[playhead - 1 min, playhead + 3 min]`, and hot
   segment leaf hash trees for zero-copy MSE `Transferable` appends and instant
   re-uploading.
2. **Warm tier (OPFS pack slabs)**: fixed-size ~64 MiB pack slabs
   (`pack-0000.opfs`, ...) storing segment bytes + per-segment leaf hashes plus
   a checksummed `index.cbor`, using synchronous `FileSystemSyncAccessHandle`
   inside the Worker. Budget is capped at ≤ 50% of
   `navigator.storage.estimate().quota` after requesting
   `navigator.storage.persist()`.

### 3.1 Eviction policy (browser)

1. **Rare-reserve (10% of budget)**: keep globally rarest segments (from the
   availability table) so browser peers strengthen swarm redundancy.
2. **Farthest-behind playhead** (already watched).
3. **Farthest-ahead beyond window** (over-fetched backfill).

Any `QuotaExceededError` or missing OPFS degrades cleanly to RAM-only streaming
(`L_STORE_QUOTA` / `L_PLATFORM_NO_OPFS`) without interrupting playback.

---

## 4. Storage adapter boundary

`pw-core` stays synchronous and zero-I/O, interacting exclusively via
`PersistSegment { stream, seg, bytes, leaf_hashes }`, `LoadBlock`,
`InvalidateSegment`, `FlushStore`, and `Evict` commands
([core-api.md](../spec/core-api.md) §3). Platform shells implement atomic
per-segment native files (`pw-node`) or OPFS pack slabs (`pw-wasm`) behind this
uniform interface.
