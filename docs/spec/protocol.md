---
tier: normative
---

# Protocol Schema (normative)

This document is the **normative** definition of PeerWatch v3's wire objects,
encoding, authority model, and validation rules. Other documents explain the
*why* and subsystem behaviour; when they disagree with this file, this file
wins (see the precedence ladder in [README](../README.md)).

The protocol version is **3**. RFC 2119 keywords (**MUST**, **MUST NOT**,
**SHOULD**, **MAY**) are used normatively across `docs/spec/`.

---

## 1. Encoding and framing

### 1.1 Serialization

- Wire framing, canonical CBOR encoding/decoding, `RawSignedEnvelope`, wire
  schemas, relay frames, and pre-allocation limits live in the `pw-wire` crate
  (shared by `pw-core`, `pw-wasm`, `pw-node`, `pw-relay`, and `pw-sim`).
- All payloads are **deterministic CBOR** (RFC 8949 §4.2): definite lengths,
  shortest-form integers, and map keys sorted by their encoded bytes.
- Hashes and signatures of protocol objects are computed over the exact
  canonical CBOR byte string prefixed with a domain string (§3). Signed CRDT
  and authority records travel as `RawSignedEnvelope { raw_body_bytes,
  signature }` (§5) so receivers verify signatures directly over the received
  `raw_body_bytes` and gossip those exact bytes without decode/re-encode cycles.
- Unknown CBOR map keys are ignored. Unknown message types follow §10.
- Decoders MUST enforce maximum nesting depth (16), maximum collection length
  (4096), and maximum byte/text length **before** allocating.

### 1.2 Transport channels

WebRTC DataChannels are message-oriented: one envelope = one DataChannel
message.

| Channel | SCTP mode | Traffic |
|---------|-----------|---------|
| `control` | reliable, ordered | handshake, CRDT state digest, leases, governance, queue, sync, chat, availability |
| `bulk` | reliable, ordered | `STATE_SYNC` batches, manifest head/chunks/appends, subtitles |
| `data` | reliable, unordered | `REQUEST`, `BLOCK`, `CANCEL`, `NOT_HAVE` |

Because all three DataChannels share one SCTP association and congestion
window, senders MUST pace `data` and `bulk` writes against **aggregate**
`bufferedAmount` across `data` + `bulk` (high watermark 256 KiB, low watermark
128 KiB) so `SYNC`, `PING`, and votes on `control` do not suffer SCTP
bufferbloat.

### 1.3 Envelope

```
Envelope = {
  v:       uint,                  // 3
  t:       uint,                  // message type (from schema/messages.yaml)
  flags:   uint,                  // bit 0 signed, bit 1 optional, bit 2 bulk
  room:    bytes .size 16,        // room_id
  stream:  bytes .size 16 / null,
  author:  bytes .size 32 / null, // Ed25519 public key; required if signed
  seq:     uint / null,           // per-(author, stream, type, term) replay counter
  payload: bytes,                 // canonical CBOR of the per-type struct
  sig:     bytes .size 64 / null, // Ed25519 signature; required iff bit 0 set
}
```

- `room` binds every message to one room. A receiver MUST reject any envelope
  whose `room` does not match the connection's authenticated room.
- `author` is required for every signed message and every gossiped message so
  forwarded objects remain independently verifiable.
- `seq` is required for replay-sensitive signed messages (`SYNC`, `START_AT`,
  `MANIFEST_APPEND`, `CONTROL_REQ`, `CHAT`, `PEER_SIGNAL_KEY`).
  Receivers track the highest accepted `seq` per `(author, stream, type, term)`
  and reject stale or duplicate values.
- `sig` is computed over:
  ```
  "pw-envelope-v3" || canonical(Envelope without sig)
  ```
  and MUST verify against `author`.
- `AUTH` (§4.3) is sent with envelope `flags & 1 == 0` (`sig = null`); its
  transcript-bound `auth_sig` inside the payload is the sole signature for the
  handshake.

### 1.4 Message size

- Default maximum envelope: **64 KiB**.
- `HELLO` advertises `max_message_size`; the negotiated value is
  `min(local, remote)`. Supported range: **48 KiB–256 KiB**.
- `BLOCK` carries up to a 32 KiB block plus its Merkle proof (≤ 12 hashes =
  384 B for a 128 MiB segment) and fits comfortably inside 48 KiB.
- `MANIFEST_CHUNK` payload is at most 32 KiB.

### 1.5 Integrity layers

| Layer | Protects | Mechanism |
|-------|----------|-----------|
| Transport | connection confidentiality & forward secrecy | DTLS 1.2/1.3 (WebRTC) |
| Identity | authorship & transport binding | Ed25519 + AUTH DTLS fingerprint binding |
| Membership | room admission & kick exclusion | signed `MEMBER_ADD` chain + `KICK_CERT` banlist |
| Authority | host clock, manifest, queue, governance | `HostLease`, `VoteCertificate`, `QueueClaim`, `term` (§5) |
| Content metadata | manifest & subtitles | host signature + `manifest_hash` + chunk hashes |
| Content bytes | every block | BLAKE3 Merkle proof against `segment_root` (§6) |
| Availability | segment bitmaps & frontier masks | untrusted scheduling hint only |

---

## 2. Identifiers and capabilities

```
PeerId     = base32(BLAKE3("pw-peer-v3" || ed25519_pubkey))  // 52 chars
RoomId     = BLAKE3("pw-genesis-v3" || canonical(RoomGenesisBody))[0..16]  // genesis-pinned 128-bit ID
StreamId   = 128-bit random
Hash32     = 32-byte BLAKE3 output
PublicKey  = 32-byte Ed25519 public key
EncPubKey  = 32-byte X25519 public key
Signature  = 64-byte Ed25519 signature
Term       = uint64, monotonically increasing host lease number
RoomMode   = DEMOCRATIC | COLLABORATIVE
```

`PeerId` is displayed as `pw:<first 8 chars>…`. A new keypair is a new peer.

### 2.1 Capabilities

`HELLO` carries structured capability declarations:

```
Caps = {
  flags: u64,               // NATIVE, LOW_UPLOAD, VOICE, STORAGE_CLASS, PERSISTENT
  storage_budget_mb: u32,   // 0 = memory-only / streaming-only
  containers: [Container],  // FMP4 | WEBM
  video_codecs: [VideoCodec], // H264 | VP9 | AV1 | HEVC
  audio_codecs: [AudioCodec], // AAC | OPUS
  max_h264_level: u16,      // e.g. 41 = Level 4.1 (0 if H264 unsupported)
}
```

Bit assignments for `flags`:

| Bit | Flag | Meaning |
|----:|------|---------|
| 0 | `NATIVE` | native daemon (`pw-node`) rather than browser WASM |
| 1 | `LOW_UPLOAD` | metered or constrained uplink |
| 2 | `VOICE` | Opus voice tracks supported (v2 / post-v1) |
| 3–5 | `STORAGE_CLASS` | 0 none, 1 sliding window, 2 medium, 3 full cache |
| 6 | `PERSISTENT` | persistent storage granted |

#### 2.1.1 Dynamic codec compatibility gate

Structured `Caps` let proposers choose a sensible pipeline (`REMUX` vs
`TRANSCODE_AHEAD` vs `WEBM`) before building a proposal, without forcing peers
to enumerate every H.264 profile/level string in `HELLO`.

When a `PROPOSAL(PLAY_VIDEO)` or `QUEUE_ADD` arrives carrying the exact
container/codec MIME string (`StreamParams.mime`, e.g.
`video/mp4; codecs="avc1.640028,mp4a.40.2"`), each peer runs its local live
compatibility check (`MediaSource.isTypeSupported(mime)` in browser or native
local Web UI MSE mode) and MAY broadcast `PROPOSAL_COMPAT { proposal_id,
playable, reason }`.

- A proposer MUST choose `FMP4` (H.264/AAC) unless every connected peer
  declares `WEBM` + `VP9` + `OPUS` in `Caps`.
- If any peer reports `playable: false` in `PROPOSAL_COMPAT`, the UI warns the
  room and the proposer may re-propose via `TRANSCODE_AHEAD` to baseline/high
  H.264 + AAC-LC.

---

## 3. Canonical hash preimages

Every hash uses a distinct v3 domain prefix:

```
peer_id       = BLAKE3("pw-peer-v3" || pubkey)
room_id       = BLAKE3("pw-genesis-v3" || raw_genesis_body)[0..16]
room_channel  = BLAKE3("pw-channel-v3" || room_id || room_secret)
alias         = HMAC-SHA256(room_secret, "pw-alias-v3" || peer_id)[0..16]
invite_channel= BLAKE3("pw-invite-v3" || room_id || invite_id)
invite_key    = HKDF-SHA256(secret, salt=room_id || invite_id, info="pw-invite-v3", L=32)
block_hash    = BLAKE3("pw-block-v3" || block_bytes)
segment_root  = merkle_root("pw-segment-v3", block_hashes, block_count)
manifest_hash = BLAKE3("pw-manifest-v3" || canonical(manifest_body))
chunk_hash    = BLAKE3("pw-manifest-chunk-v3" || canonical(chunk_body))
content_id    = BLAKE3("pw-content-v3" || stream_id || manifest_hash_final)
proposal_id   = BLAKE3("pw-proposal-v3" || raw_proposal_body)
vote_id       = BLAKE3("pw-vote-v3" || raw_vote_body)
lease_hash    = BLAKE3("pw-lease-v3" || raw_lease_body)
cert_hash     = BLAKE3("pw-cert-v3" || raw_cert_body)
record_hash   = BLAKE3("pw-record-v3" || canonical(raw_signed_envelope))
```

### 3.1 Merkle tree

- Leaves are 32-byte `block_hash` values for blocks `0..block_count` of one
  segment.
- Interior nodes hash `BLAKE3("pw-merkle-v3" || left || right)`.
- Odd leaf: promote unchanged to the next level.
- Single-block segment (`block_count == 1`): `segment_root = block_hashes[0]`,
  proof is empty `[]`.
- Proof for leaf `i` is the ordered sibling list bottom-up.

---

## 4. Identity, AUTH, and room membership

### 4.1 Keys

Every installation holds:

- Ed25519 signing keypair (`sk`, `pk`) → `PeerId`.
- X25519 encryption keypair (`esk`, `epk`) — used for invite acceptance and
  peer-to-peer signaling encryption (ephemeral `signal_pub` rotated per room
  session).

### 4.2 HELLO

```
HELLO = {
  version: uint,            // 3
  pubkey: PublicKey,
  enc_pubkey: EncPubKey,
  nonce: bytes .size 32,
  caps: Caps,
  max_message_size: uint,
}
```

### 4.3 AUTH transcript

For initiator `I` and responder `R` on a freshly opened `control` channel:

```
transcript =
  "pw-auth-v3"
  || room_id
  || pubkey_I || pubkey_R
  || enc_pubkey_I || enc_pubkey_R
  || nonce_I || nonce_R
  || dtls_fingerprint_I || dtls_fingerprint_R
  || canonical(caps_I) || canonical(caps_R)
  || version

auth_tag = HMAC-SHA256(room_secret, "pw-auth-tag-v3" || transcript)
auth_sig = Ed25519(sk, "pw-auth-sig-v3" || transcript || auth_tag)

AUTH = { auth_tag, auth_sig }
```

Verification rules:

1. Both sides MUST verify `auth_tag` against `room_secret` and `auth_sig`
   against the peer's `pubkey` from `HELLO`.
2. Both sides MUST verify that the peer's `pubkey` is **not** in the verified
   `KICK_CERT` banlist (`BYE(PW_BANNED)` if banned).
3. Both sides MUST verify that the peer is authorized in the room membership
   log (`genesis.creator_pubkey` or a valid `MEMBER_ADD` chain; a newly
   admitted peer presents its `MEMBER_ADD` inside its initial `SignalEnvelope`
   and in `STATE_SYNC`).
4. Role ordering (`I` before `R`, determined deterministically by
   `alias_I < alias_R`) prevents reflection. DTLS fingerprints bind identity to
   the WebRTC transport.

### 4.4 Room secret and kick exclusion (no key rotation)

A room has one 32-byte `room_secret` generated at `ROOM_GENESIS` and delivered
confidentially to admitted members in `JOIN_ACCEPT`.

- **No epoch rotation and no relay lobby exist in v3.**
- All peer-to-peer traffic is encrypted with per-connection ephemeral DTLS, and
  all signaling envelopes are encrypted with per-message ephemeral X25519.
- When a `KICK` vote passes, every member records the verified `KICK_CERT` in
  its CRDT state, closes the connection with `BYE(PW_BANNED)`, ignores all
  further `SignalEnvelope`s from that peer, and rejects any future AUTH from
  its `pubkey`.
- See [identity.md](../design/identity.md) §3 and
  [design-log.md](../design/design-log.md) D25 for the rationale.

---

## 5. CRDT room state and authority objects

Durable room state is a **join-semilattice (set union + max)** of
self-verifying signed records, synchronized via `STATE_DIGEST` / `STATE_SYNC`.
There is no monolithic host-authored `ROOM_STATE` snapshot.

Every CRDT and authority record travels on the wire, is stored, and is gossiped
as a **`RawSignedEnvelope`**:

```
RawSignedEnvelope = {
  raw_body_bytes: bytes,        // exact canonical CBOR bytes of the typed body
  signature: Signature,         // Ed25519(sk, domain || raw_body_bytes)
}
```

Receivers MUST verify `signature` directly over `domain || raw_body_bytes`
against the signer key decoded from `raw_body_bytes`, and MUST preserve and
gossip the exact received `RawSignedEnvelope` bytes without decode/re-encode
cycles.

Typed record bodies (each wrapped in `RawSignedEnvelope`):

```
RoomGenesisBody = {             // domain: "pw-genesis-v3"
  mode: RoomMode,               // DEMOCRATIC | COLLABORATIVE
  creator_pubkey: PublicKey,
  created_ms: uint,
  nonce: bytes .size 16,
}
// Genesis-pinned RoomId:
//   room_id = BLAKE3("pw-genesis-v3" || raw_genesis_body)[0..16]

MemberAddBody = {               // domain: "pw-member-add-v3"
  room_id: RoomId,
  invite_id: bytes .size 16,
  member_pubkey: PublicKey,
  member_enc_pubkey: EncPubKey,
  accepter_pubkey: PublicKey,   // must already be valid in membership log
}

ByeRecordBody = {               // domain: "pw-bye-v3"
  room_id: RoomId,
  peer_pubkey: PublicKey,
  code: ByeCode,                // PW_NORMAL prunes peer from eligible voters
  reason: tstr,
}

PeerSignalKeyBody = {           // domain: "pw-signal-key-v3"
  room_id: RoomId,
  peer_pubkey: PublicKey,
  signal_pub: EncPubKey,        // per-room session X25519 key
  seq: uint,                    // self-signed by peer_pubkey
}
```

State derivation rules (identical on every peer):

- **Genesis verification**: `room_id` MUST equal
  `BLAKE3("pw-genesis-v3" || genesis.raw_body_bytes)[0..16]` and
  `genesis.signature` MUST verify against `creator_pubkey`. Room mode and
  creator are cryptographically pinned into `room_id`.
- **Admitted members** = `{ genesis.creator_pubkey } ∪ { m.member_pubkey |
  valid MemberAdd chain from genesis }`.
- **Banlist** = `{ k.target_pubkey | verified KickCertificate }`. Every peer
  gossips `KickCertificate` hashes in `STATE_DIGEST`; no Host can omit a ban.
- **Departed members** = `{ b.peer_pubkey | verified ByeRecord(PW_NORMAL) }`.
- **Eligible voters** = `Admitted \ Banlist \ Departed` (all non-banned
  admitted members who have not sent a signed `BYE`).
- **Current Host** = the valid `HostLease` with the highest `term`, provided no
  conflicting valid `HostLease` exists for that `term` (§5.5).
- **Shared Queue** (in `COLLABORATIVE` mode) = add/remove set of signed
  `QUEUE_ADD` and `QUEUE_REMOVE` records, ordered deterministically by
  `(lamport, entry_id)`.

### 5.1 HostLease

```
HostLeaseBody = {               // domain: "pw-lease-v3", wrapped in RawSignedEnvelope
  room_id: RoomId,
  term: uint,                       // 0 = no host; first lease = 1
  prev_lease_hash: Hash32 / null,   // null only for term 1
  stream_id: StreamId,
  host_pubkey: PublicKey,
  started_at_media_ms: uint,
  authority: VoteCertificate | QueueClaim,
}

QueueClaim = {
  entry_id: Hash32,                 // references a valid QUEUE_ADD in COLLABORATIVE mode
  prev_stream_ended: bool,
}
```

Receivers accept a `HostLease` only if:

1. `signature` verifies over `raw_body_bytes` against `host_pubkey`, and
   `host_pubkey` is an eligible (admitted, non-banned, non-departed) member;
2. `authority` is valid (`VoteCertificate` for `PLAY_VIDEO` in either mode, or
   `QueueClaim` in `COLLABORATIVE` mode referencing an unremoved `QUEUE_ADD`
   authored by `host_pubkey`);
3. `term > current_term` and no conflicting valid `HostLease` exists for
   `term` (if two distinct valid `HostLease`s exist for the same `term`, halt
   that term with an explicit governance fault per §5.5 rather than breaking
   ties silently by arrival order or hash);
4. `prev_lease_hash` chains to the prior accepted lease (or null for term 1).

Host-only messages (`SYNC`, `START_AT`, `MANIFEST_HEAD`, `MANIFEST_APPEND`,
`MANIFEST_FINAL`) MUST match the current `HostLease`'s `(stream_id, term)` and
`host_pubkey`, with strictly increasing `seq`.

### 5.2 Proposals and VoteCertificate

```
ProposalBody = {                // domain: "pw-proposal-v3", wrapped in RawSignedEnvelope
  room_id: RoomId,
  kind: PLAY_VIDEO | KICK,
  payload: PlayVideoPayload | KickPayload,
  proposer_pubkey: PublicKey,
  opens_at_ms: uint,
  closes_at_ms: uint,
}

VoteBody = {                    // domain: "pw-vote-v3", wrapped in RawSignedEnvelope
  proposal_id: Hash32,          // BLAKE3("pw-proposal-v3" || raw_proposal_body)
  approve: bool,
  voter_pubkey: PublicKey,
  created_at_ms: uint,
}

VoteCertificateBody = {         // domain: "pw-cert-v3", wrapped in RawSignedEnvelope
  proposal_id: Hash32,
  votes: [RawSignedEnvelope],   // raw signed Vote envelopes verbatim
  result: PASS | FAIL,
  assembler_pubkey: PublicKey,
}
```

Validity rules:

- **Admitted-minus-`BYE` quorum**: `EligibleVoters = Admitted \ Banlist \
  Departed` (all non-banned admitted members who have not sent a signed `BYE`).
  Proposals MUST NOT carry a proposer-frozen connectivity snapshot.
- Every included `Vote` envelope's signature MUST verify directly over its
  `raw_body_bytes`, with `vote.proposal_id == proposal_id` and
  `voter_pubkey ∈ EligibleVoters`.
- **No duplicate or conflicting voter**: a certificate containing two votes
  from the same `voter_pubkey` is **invalid**. If a peer observes two different
  valid signed `Vote` envelopes from the same key for the same `proposal_id`,
  that voter's votes for the round are voided and an explicit governance fault
  is raised (§5.5).
- `result == PASS` iff `approvals > |EligibleVoters| / 2` (strict majority).
  `result` MUST match the recomputed tally.
- If two conflicting valid `VoteCertificate`s are observed for the same
  `proposal_id` / governance round, halt that round with an explicit governance
  fault (§5.5) instead of silently picking one by arrival order or hash.

### 5.3 Host loss (Pause & Drain)

PeerWatch v1 does **not** perform automatic host takeover.

1. When the current Host disconnects (`IceFailed`, `ConsentExpired`, or signed
   `BYE`), the room enters `Draining` and emits `HostChanged { host: None,
   reason: HostLost }`.
2. Followers continue playing verified segments already held by the room up to
   the furthest contiguous verified frontier, then pause cleanly at the
   frontier (`StreamEnded { reason: HostLost }`).
3. To resume watching:
   - In **`DEMOCRATIC`** mode: any member opens a fresh `PROPOSAL(PLAY_VIDEO)`
     vote; upon strict-majority `VoteCertificate`, the winner mints
     `HOST_LEASE(term + 1)`.
   - In **`COLLABORATIVE`** mode: the owner of the next unplayed `QueueEntry`
     advances the queue and claims `HOST_LEASE(term + 1)` via `QueueClaim` (or
     a peer queues a new file).

### 5.4 BanEntry and KICK

```
BanEntry = {
  target_pubkey: PublicKey,
  certificate: RawSignedEnvelope,   // passed KICK VoteCertificate
}
```

A room-wide ban takes effect only with a verified `KickCertificate` (a passed
`VoteCertificate` whose proposal kind is `KICK`, evaluated over
`EligibleVoters`). Local bans for cryptographic offenses (bad block Merkle
proof, forged signature) take effect immediately on the witnessing peer without
waiting for a vote.

### 5.5 Governance faults

Silent arrival-order or hash tie-breaking MUST NOT resolve conflicting
authority claims. A peer MUST raise an explicit governance fault whenever it
observes:

1. **Voter equivocation**: two distinct valid signed `Vote` envelopes from the
   same `voter_pubkey` for the same `proposal_id` (different `approve` values).
   The voter's votes for that proposal are voided, the peer records an
   authority strike (`PW_AUTHORITY_VIOLATION` / `PW_GOVERNANCE_FAULT`), and the
   conflicting signed envelopes are preserved as evidence.
2. **Conflicting valid certificates or leases**: two distinct valid
   `VoteCertificate`s with conflicting outcomes for the same `proposal_id` /
   round, or two distinct valid `HostLease` envelopes for the same `term`.
   The peer **halts** that round or term, stops accepting host-only commands
   for the faulted term, emits `UiEvent::GovernanceFault` with the conflicting
   envelopes as cryptographic evidence, and gossips the evidence via
   `STATE_SYNC` so all honest peers halt consistently until the room resolves
   the conflict (e.g., via `KICK` or starting a clean round/room).

---

## 6. Manifest and 2-level content model

### 6.1 Granularity and normative output profile

PeerWatch v3 uses a **2-level** data hierarchy — segments align directly with
playback and integrity:

| Level | Size | Role |
|-------|------|------|
| **Segment** | ≈ 4 s (keyframe-aligned, variable byte length) | **Playback, integrity, and availability unit.** Segment `0` is the primary init segment; `1..=N` are strictly monotonic append-only entries. |
| **Block** | ≤ 32 KiB (32,768 B) | **Request, transfer, and Merkle leaf unit.** Addressed by `(seg, block)`. |

- Each segment `s` has exact `byte_len` and
  `block_count = ceil(byte_len / 32768)`.
- Blocks `0..block_count-1` have length `32768`; the final block of a segment
  has length `byte_len - (block_count - 1) * 32768` (in `1..=32768`).
- A `BLOCK` with the wrong length for `(seg, block)` is a protocol violation.

**Shared normative output profile** (both native `ffmpeg` and browser JS
transmux `mp4box.js`/`mediabunny` MUST satisfy these rules, verified against a
shared golden corpus):

- **`FMP4` (default — H.264 + AAC)**:
  - `INIT` segment: `ftyp` + `moov` (`empty_moov`, no `mdat`, consistent track
    IDs and timescale).
  - `MEDIA` segment: self-contained single `moof` + `mdat` fragment beginning
    on a keyframe (IDR / random-access point), with `default_base_moof` set and
    explicit `tfdt` (Track Fragment Decode Time) matching `[t_start_ms,
    t_end_ms]`.
  - Encoder parameter sets (SPS/PPS, profile, level, pixel format, resolution,
    audio sample rate/channels) MUST remain consistent across seek-restarts so
    MSE never hits `DecodeError`, OR the Host MUST emit an explicit appended
    `INIT` segment referenced via `SegmentEntry.init_seg_index`.
- **`WEBM` (secondary — VP9 + Opus, unanimous peers only)**:
  - `INIT` segment: EBML Header + Segment Info + Tracks.
  - `MEDIA` segment: single keyframe-first EBML `Cluster` with explicit cluster
    `Timecode` matching `[t_start_ms, t_end_ms]`.

### 6.2 StreamParams and SubtitleTrack

```
StreamParams = {
  profile: FMP4 | WEBM,
  mime: tstr .size (1..160),        // exact MSE MIME+codecs string
  block_length: 32768,
  target_segment_ms: 4000,
  audio_lang: tstr / null,
}

SubtitleTrack = {
  id: uint,
  lang: tstr .size (1..16),
  label: tstr .size (1..64),
  format: WEBVTT,
  byte_len: uint,
  hash: Hash32,                     // BLAKE3("pw-sub-v3" || bytes)
  bytes: bytes / null,              // inline if <= 16 KiB, else fetched via bulk
}
```

### 6.3 ManifestHead

```
ManifestHead = {
  stream_id: StreamId,
  term: uint,
  seq: uint,
  version: uint,
  manifest_hash: Hash32,
  params: StreamParams,
  segment_count: uint,              // includes segment 0 (primary init)
  total_bytes: uint / null,         // null while live-transcoding
  duration_ms: uint / null,         // null while live-transcoding
  init_segment: SegmentEntry,       // segment index 0 (kind=INIT: ftyp+moov / EBML header)
  subtitles: [SubtitleTrack],       // optional WebVTT sidecars (<= 16 tracks)
  chunk_hashes: [Hash32],           // 32 KiB chunks covering segments 1..N
  chunk_count: uint,
}
```

- `chunk_count` MUST equal `len(chunk_hashes)`.
- A 2-hour movie (~1,800 segments × ~56 B) has a ~100 KiB manifest (~4 chunks
  total), regardless of whether the video is 2 Mbps SD or 100 GB 4K.

### 6.4 ManifestChunk and SegmentEntry

```
SegmentEntry = {
  seg_index: uint,                  // strictly monotonic, append-only, immutable (0 = primary init)
  kind: INIT | MEDIA,               // INIT for seg 0 or per-seek-run init; MEDIA for fragments
  init_seg_index: uint / null,      // for MEDIA: referenced INIT segment (null => 0)
  t_start_ms: uint,                 // 0 for INIT; media timeline start ms for MEDIA
  t_end_ms: uint,                   // 0 for INIT; media timeline end ms for MEDIA
  byte_len: uint,                   // exact segment length in bytes
  segment_root: Hash32,             // BLAKE3 Merkle root over segment blocks
}

ManifestChunk = {
  stream_id: StreamId,
  version: uint,
  chunk_index: uint,
  segments: [SegmentEntry],         // <= 512 entries per 32 KiB chunk
}
```

- **`seg_index` is strictly monotonic, append-only, and immutable**: once
  accepted, a `SegmentEntry` at `seg_index` MUST NEVER be overwritten or
  mutated, and Hosts MUST NEVER guess sparse future `seg_index` values.
- **Timeline mapping**: playback and seeking map media timestamps `t_ms` to
  segments via `[t_start_ms, t_end_ms]`, never by assuming `seg_index * 4000 ==
  t_start_ms`.
- Every segment begins at byte `0` of its own byte range and ends at `byte_len`,
  eliminating cross-segment coupling and enabling zero-scan MSE
  `appendBuffer()`.

### 6.5 Live append, seek-restart, and finalization

- `stream_id` is fixed at proposal/queue time and never changes.
- `MANIFEST_APPEND`:
  ```
  MANIFEST_APPEND = {
    stream_id, term, seq,
    from_version: uint,
    to_version: uint,               // must equal from_version + 1
    new_segments: [SegmentEntry],   // <= 256 entries; strictly contiguous from prev segment_count
    new_chunk_hashes: [Hash32],
    new_manifest_hash: Hash32,
    new_segment_count: uint,
  }
  ```
  `new_segments` MUST carry strictly contiguous `seg_index` values starting at
  the previous `segment_count` (`prev, prev+1, ...`). Receivers MUST reject any
  append that overwrites an existing `seg_index` or introduces sparse index
  gaps. When a live-transcoding Host seeks past the encoded frontier, the media
  pipeline increments `gen_id`, cleanly kills the previous encoder, restarts at
  `target_ms` with pinned SPS/PPS (or emits a new `INIT` segment entry), and
  appends the post-seek `MEDIA` segments at the next monotonic `seg_index`
  tagged with their true `[t_start_ms, t_end_ms]` bounds.
- `MANIFEST_FINAL`:
  ```
  MANIFEST_FINAL = {
    stream_id, term, seq,
    content_id: Hash32,             // BLAKE3("pw-content-v3" || stream_id || final_manifest_hash)
    final_manifest_hash: Hash32,
    final_segment_count: uint,
    final_total_bytes: uint,
    final_duration_ms: uint,
  }
  ```

### 6.6 Request lifecycle, block verification, and strict local blame

```
REQUEST = {
  stream_id: StreamId,
  req_id: uint,                     // per-request correlation ID
  sched_gen: uint,                  // scheduler epoch (bumped on seek / stream change)
  want: [{ seg: uint, block_indices: [uint] }],
}

BLOCK = {
  stream_id: StreamId,
  req_id: uint,
  sched_gen: uint,
  seg: uint,
  block: uint,
  bytes: bstr,                      // <= 32768 bytes
  proof: [Hash32],                  // Merkle path to segments[seg].segment_root
}

CANCEL = {
  stream_id: StreamId,
  req_id: uint,
  sched_gen: uint,
  want: [{ seg: uint, block_indices: [uint] }],
}

NOT_HAVE = {
  stream_id: StreamId,
  req_id: uint,
  sched_gen: uint,
  missing: [{ seg: uint, block_indices: [uint] }],
}
```

1. **Receiver credit caps & `NOT_HAVE`**: receivers enforce bounded per-peer
   `REQUEST` queue/credit caps (`≤ Q` queued blocks per peer, bounded total
   upload queue depth). If a receiver no longer holds a requested `(seg,
   block)` (e.g., evicted after its last `AVAILABILITY`), it replies with
   `NOT_HAVE` tagged with the same `(req_id, sched_gen)` so the requester
   re-schedules immediately without waiting for `μ + 3σ` timeout.
2. **Stale / unsolicited frame tolerance (zero false positives)**: if a
   `BLOCK` arrives for an unknown stream, stale `sched_gen`, cancelled/duplicate
   `req_id`, or unknown `segment_root` (not yet fetched), receivers MUST NOT
   ban or strike the sender. Valid in-flight blocks for a known needed segment
   MAY still be verified and cached; stale or unsolicited frames are dropped
   safely.
3. **Cryptographic verification & strict blame**: for any `BLOCK` referencing a
   known immutable `(stream_id, seg, block)`:
   - Receiver checks `bytes.len()` matches the exact expected length from
     `SegmentEntry.byte_len`.
   - Receiver computes `BLAKE3("pw-block-v3" || bytes)` and verifies `proof`
     against `segment_root` from a verified manifest chunk/append.
   - **Instant local ban applies ONLY** when `bytes.len()` is wrong or the
     Merkle proof fails cryptographically for that known `(stream_id, seg,
     block)`.
4. Receivers MUST NEVER upload an unverified block. Once verified in RAM, a
   block MAY be served to peers immediately without waiting for disk durability
   (see [storage.md](../design/storage.md) §1). Persisted per-segment leaf
   hashes allow serving proofs for stored blocks with a single 32 KiB read.

### 6.7 Compact availability encoding (`AVAILABILITY`)

```
Bitmap = {
  encoding: RAW | RLE,
  total_bits: uint,                 // max segment index + 1
  data: bytes,                      // RAW: ceil(total_bits/8) bytes;
                                    // RLE: packed (start: u32, len: u32) runs
}

FrontierMask = {
  seg: uint,
  block_mask: bytes,                // compact bitset of verified blocks in `seg`
}

AVAILABILITY = {
  stream_id: StreamId,
  version: uint,
  segments: Bitmap,                 // completed segments
  frontier: [FrontierMask],         // <= 8 in-progress segments near playhead
}
```

- Senders pick whichever of `RAW` or `RLE` is smaller (for a 2-hour movie:
  8 bytes `RLE` for a complete seeder, ≤ 226 bytes `RAW` worst case).
- `frontier` lets peers advertise verified 32 KiB blocks of an in-progress
  urgent segment immediately for sub-second Host fan-out.
- An `AVAILABILITY` referencing segments beyond the receiver's manifest
  `segment_count` MUST be buffered as a manifest-version signal (triggering a
  manifest resync), never scored as a strike unless it remains invalid after
  resync.

---

## 7. Message catalog

`✍` means the envelope MUST carry a valid `sig` and `author`. `✍(host)` means
the sender MUST also be the current `HostLease` holder for `(stream_id, term)`.

> The tables in §7.1–§7.7 are **generated** from
> [`schema/messages.yaml`](../schema/messages.yaml) by
> `scripts/gen_catalog.py`. Do not edit them by hand.

### 7.1 Identity and transport

<!-- CATALOG:7.1 -->
| ID | Type | ✍ | Payload | Channel | When |
|---:|------|---|---------|---------|------|
| 0x01 | `HELLO` | — | { version, pubkey, enc_pubkey, nonce, caps, max_message_size } | control | first message each way on a new control channel; every field is bound by AUTH |
| 0x02 | `AUTH` | — | { auth_tag, auth_sig } per §4.3 | control | answers HELLO; single transcript-bound signature + room_secret MAC |
| 0x03 | `PING` | — | { t0 } | control | every 5 s per connection |
| 0x04 | `PONG` | — | { t0 } | control | echoes PING; feeds the windowed-min RTT estimator |
| 0x05 | `BYE` | ✍ | { code, reason } | control | clean exit (gossiped as signed record to prune eligible voter set) or rejection; codes in errors.md |
<!-- /CATALOG:7.1 -->

### 7.2 Room state and presence

<!-- CATALOG:7.2 -->
| ID | Type | ✍ | Payload | Channel | When |
|---:|------|---|---------|---------|------|
| 0x10 | `STATE_DIGEST` | — | { member_hashes, bye_hashes, kick_hashes, lease_term, lease_hash, proposal_ids, queue_head, signal_key_seqs } | control | after AUTH and periodically on change; reconciles CRDT room state |
| 0x11 | `STATE_SYNC` | — | { genesis?, member_adds, bye_records, kick_certs, host_lease?, proposals, queue_events, signal_keys } | bulk | sends raw signed envelopes missing from a peer's STATE_DIGEST |
| 0x12 | `HOST_LEASE` | ✍(host) | HostLease (§5.1) | control | broadcast on vote pass or collaborative queue advance |
| 0x13 | `PEER_SIGNAL_KEY` | ✍ | { room_id, signal_pub, seq } | control | self-signed signaling key announcement; gossiped in room state |
| 0x14 | `PRESENCE` | — | { status, buffered_ms } | control | on change; liveness and buffer depth only, no media position |
<!-- /CATALOG:7.2 -->

### 7.3 Manifest

<!-- CATALOG:7.3 -->
| ID | Type | ✍ | Payload | Channel | When |
|---:|------|---|---------|---------|------|
| 0x18 | `MANIFEST_HEAD` | ✍(host) | ManifestHead (§6.3) | bulk | on stream activation and on demand |
| 0x19 | `MANIFEST_CHUNK` | — | { stream_id, version, chunk_index, chunk_hash, bytes } | bulk | snapshot transfer (~100 KB total for 2 h movie); designated responder only |
| 0x1A | `MANIFEST_GET` | — | { stream_id, version, chunk_indices, responder } | bulk | request missing chunks; `responder` prevents N-way amplification |
| 0x1B | `MANIFEST_APPEND` | ✍(host) | §6.5 | bulk | monotonic append-only live-transcode segment growth (normal or post-seek) |
| 0x1C | `MANIFEST_FINAL` | ✍(host) | §6.5 | bulk | stream complete; assigns final content_id |
<!-- /CATALOG:7.3 -->

### 7.4 Swarm data

<!-- CATALOG:7.4 -->
| ID | Type | ✍ | Payload | Channel | When |
|---:|------|---|---------|---------|------|
| 0x20 | `AVAILABILITY` | — | { stream_id, version, segments: Bitmap, frontier: [{ seg, block_mask }] } | control | every 1 s to every peer; compact raw/RLE segment bitmap + active frontier block masks |
| 0x21 | `REQUEST` | — | { stream_id, req_id, sched_gen, want: [{ seg, block_indices }] } | data | batched block request tagged with (req_id, sched_gen); total blocks <= Q within receiver credit cap |
| 0x22 | `BLOCK` | — | { stream_id, req_id, sched_gen, seg, block, bytes, proof } | data | one <=32 KiB block plus its Merkle path to segment_root |
| 0x23 | `CANCEL` | — | { stream_id, req_id, sched_gen, want: [{ seg, block_indices }] } | data | kills queued requests matching (req_id, sched_gen) only; in-flight blocks are verified or dropped safely |
| 0x24 | `NOT_HAVE` | — | { stream_id, req_id, sched_gen, missing: [{ seg, block_indices }] } | data | explicit negative reply when peer lacks requested block(s); requester re-schedules immediately |
<!-- /CATALOG:7.4 -->

### 7.5 Sync, collaborative control, and host lifecycle

<!-- CATALOG:7.5 -->
| ID | Type | ✍ | Payload | Channel | When |
|---:|------|---|---------|---------|------|
| 0x28 | `SYNC` | ✍(host) | { stream_id, term, seq, play_epoch, t_media_ms, state, rate } | control | every 1 s and immediately on any transport event (increments play_epoch on transition) |
| 0x29 | `START_AT` | ✍(host) | { stream_id, term, seq, play_epoch, t_media_ms } | control | after the buffering gate (establishes initial play_epoch) |
| 0x2A | `STALL_NOTICE` | ✍ | { stream_id, term, seq, t_media_ms, reason } | control | local starvation; informs the room and the scheduler |
| 0x2F | `READY` | — | { stream_id, term, buffered_ms } | control | buffering-gate report |
| 0x35 | `CONTROL_REQ` | ✍ | { stream_id, term, action: Play \| Pause \| Seek(t_ms) \| SetRate(rate) } | control | Collaborative mode only: member asks current Host to update room transport |
<!-- /CATALOG:7.5 -->

`SYNC`/`START_AT` carry no Host wall clock; followers anchor on their own
monotonic receive clock ([sync.md](../design/sync.md) §2). The Host increments
`play_epoch` monotonically on every play/pause/seek/rate transition so
followers detect discontinuities deterministically. `CONTROL_REQ` is valid only
when `genesis.mode == COLLABORATIVE`; the Host validates it, updates local
playback, increments `play_epoch`, and immediately emits the resulting `SYNC`.

### 7.6 Governance, queue, and social

<!-- CATALOG:7.6 -->
| ID | Type | ✍ | Payload | Channel | When |
|---:|------|---|---------|---------|------|
| 0x30 | `PROPOSAL` | ✍ | Proposal (§5.2) | control | broadcast PLAY_VIDEO or KICK proposal |
| 0x31 | `VOTE` | ✍ | Vote (§5.2) | control | broadcast; non-changeable, equivocation halts/strikes |
| 0x32 | `VOTE_CERT` | ✍ | VoteCertificate (§5.2) | control | publishes strict-majority tally over admitted-minus-BYE voters |
| 0x33 | `KICK_NOTICE` | ✍ | { ban: BanEntry } | control | carries a verified KickCertificate |
| 0x34 | `PROPOSAL_COMPAT` | — | { proposal_id, playable: bool, reason? } | control | peer reports live MediaSource.isTypeSupported result for a proposal's codec |
| 0x36 | `QUEUE_ADD` | ✍ | { entry_id, stream_id, manifest_head, pipeline, lamport } | control | Collaborative mode: enqueue a video to the shared playlist |
| 0x37 | `QUEUE_REMOVE` | ✍ | { entry_id, lamport } | control | Collaborative mode: remove an entry (by its proposer or after playback) |
| 0x38 | `CHAT` | ✍ | { msg_id, ts_ms, lamport, body } | control | broadcast; dedup by msg_id; order by (lamport, ts_ms, peer_id) |
<!-- /CATALOG:7.6 -->

### 7.7 Reserved

<!-- CATALOG:7.7 -->
| Range | Use |
|-------|-----|
| 0x2B-0x2E | unassigned / reserved (never renumbered) |
| 0x40-0x4F | voice control and media tracks (v2 / post-v1) |
| 0xF0-0xFF | experimental; ignored by default |
<!-- /CATALOG:7.7 -->

---

## 8. Validation and replay rules

Every receiver validates incoming messages in strict order:

1. **Envelope**: version (`3`), size, CBOR depth/limits, `room` match.
2. **Handshake gate**: before `Established`, only `HELLO` and `AUTH` are
   accepted.
3. **Signature**: if signed, `author` is a non-banned member and `sig`
   verifies over canonical bytes (for CRDT/authority records, directly over
   `RawSignedEnvelope.raw_body_bytes`).
4. **Replay**: `seq` strictly exceeds the highest accepted value for
   `(author, stream, type, term)`; `CHAT` dedups by `msg_id`.
5. **Authority**:
   - host-only types (`SYNC`, `START_AT`, `MANIFEST_HEAD`, `MANIFEST_APPEND`,
     `MANIFEST_FINAL`) MUST match current non-faulted `HostLease`;
   - `HOST_LEASE` MUST satisfy §5.1 (conflicting valid leases for the same
     `term` halt that term per §5.5);
   - `MANIFEST_APPEND` MUST append strictly monotonic, contiguous `seg_index`
     entries without overwriting accepted segments (§6.5);
   - `KICK_NOTICE` MUST carry a verified `KickCertificate`;
   - `CONTROL_REQ`, `QUEUE_ADD`, `QUEUE_REMOVE` MUST only be accepted when
     `genesis.mode == COLLABORATIVE`.
6. **Content**: `BLOCK` verifies against a known `segment_root` (§6.6);
   `MANIFEST_CHUNK` verifies against `chunk_hashes`.
7. **Limits**: enforce per-peer token buckets (§9).

---

## 9. Limits (normative)

| Limit | Value | On excess |
|-------|------:|-----------|
| Envelope | ≤ 64 KiB (negotiated 48–256 KiB) | close + strike |
| CBOR depth / collection length | 16 / 4096 | strike |
| Control messages | ≤ 64/s and ≤ 128 KiB/s per peer | throttle → strike |
| Data bytes | ≤ 8 MiB/s burst, ≤ 4 MiB/s sustained per peer | throttle |
| Bulk/manifest bytes | ≤ 1 MiB/s per peer | throttle |
| `REQUEST` / `CANCEL` total blocks & receiver credit cap | ≤ `Q` blocks per message (`Q ≤ 64`); bounded receiver upload queue/credits per peer | ignore/throttle excess + strike on abuse |
| `AVAILABILITY` payload | ≤ 4 KiB, ≤ 1/s, ≤ 8 frontier entries | strike |
| `CHAT` body | ≤ 2 KiB | truncate + strike on repeat |
| `MANIFEST_CHUNK` | ≤ 32 KiB | strike |
| `Subtitles` per stream | ≤ 16 tracks, ≤ 2 MiB per track | reject manifest |
| Active proposals per peer | 1 | drop excess |
| Room roster ceiling | ≤ 16 active peers (8-peer validated baseline gate; hard cap 32 in membership log) | `PW_ROOM_FULL` |

### 9.1 Media parser limits

Enforced **before** allocation on all untrusted media bytes:

| Limit | Value | On excess |
|-------|------:|-----------|
| fMP4 box size (`ftyp`/`moov`/`moof`/`mdat`) | ≤ 16 MiB | reject stream |
| Init segment (`ftyp` + `moov`) total | ≤ 4 MiB | reject stream |
| Media segment (`moof` + `mdat`) total | ≤ 32 MiB | reject stream |
| Box / EBML nesting depth | ≤ 8 | reject stream |
| `moov` sample-table entries | ≤ 1,000,000 | reject stream |
| EBML cluster size (WebM) | ≤ 32 MiB | reject stream |
| Transcode read-ahead buffer | ≤ 120 s of media AND ≤ 128 MiB byte/RAM budget (configurable) | throttle pipe |
| ffmpeg/ffprobe stderr retained | ≤ 64 KiB ring | discard oldest |
| ffprobe JSON output / wall clock | ≤ 1 MiB / ≤ 30 s | kill + reject |

---

## 10. Versioning and compatibility

- `v` is the major protocol version (`3`). Mismatched major versions receive
  `BYE(PW_VERSION_MISMATCH)`.
- Minor additions use optional CBOR map keys (ignored by older decoders) or
  message types with `flags & 2 != 0` (optional). An unknown required type
  triggers `BYE(PW_UNSUPPORTED_MESSAGE)`.
- Existing field semantics MUST NOT change in place.

---

## 11. Nonpersistent in-memory signaling relay protocol

The relay (`pw-relay`) is a **nonpersistent in-memory WebSocket mailbox** that
depends on `pw-wire` (not `pw-core`). It maintains zero disk DB, zero disk
persistence, zero room history/lobby, and zero media relay — holding only live
in-memory channel subscriptions, bounded outbound send queues, and per-IP/per-alias
rate-limit buckets.

### 11.1 Relay messages

```
RelaySubscribe = {
  channel: bytes .size 32,      // room_channel or invite_channel
  alias: bytes .size 16,        // per-room alias (or random on invite channel)
}

RelayRoster = {
  aliases: [ bytes .size 16 ],  // online aliases on this channel (presence hint only)
}

RelaySignal = {
  to: bytes .size 16,
  envelope: bytes,              // opaque SignalEnvelope or InviteEnvelope
}

RelayTurnCredentials = {
  ice_servers: [ { urls: [tstr], username: tstr, credential: tstr } ],
  expires_at_ms: uint,          // short-lived HMAC coturn credentials minted by pw-relay
}

RelayLeave = {}
RelayError = { code: u16, message: tstr }
```

- The relay does **not** carry `signal_pub` in `RelayRoster`. Peers obtain
  authenticated `signal_pub` values exclusively from self-signed
  `PEER_SIGNAL_KEY` records or from the signed plaintext of an initial
  `SignalEnvelope`.
- When TURN is configured on the relay, `pw-relay` mints short-lived ephemeral
  `coturn` `use-auth-secret` HMAC credentials and delivers them to connected
  clients via `RelayTurnCredentials` on connect and before expiry. The `coturn`
  master secret MUST NEVER be embedded in native or browser clients.

### 11.2 SignalEnvelope (deadlock-free)

```
SignalEnvelope = {
  v: uint,                      // 3
  from_alias: bytes .size 16,
  to_alias: bytes .size 16,
  seq: uint,
  eph_pub: EncPubKey,           // per-message ephemeral X25519 key
  nonce: bytes .size 24,
  ciphertext: bytes,            // XChaCha20-Poly1305 AEAD
  sig: Signature,
}

SignalPlaintext = {
  from_pubkey: PublicKey,
  room_id: RoomId,
  sender_signal_pub: EncPubKey, // allows immediate encrypted reply without ROOM_STATE
  member_add: RawSignedEnvelope / null, // raw signed MemberAdd included by new joiner on first offer
  payload: bytes,               // SDP offer/answer or ICE candidates
}
```

- `key = HKDF-SHA256(X25519(eph_sk, to_signal_pub), salt=room_channel, info="pw-signal-v3", L=32)`.
- `ciphertext = XChaCha20-Poly1305(key, nonce, canonical(SignalPlaintext), aad=canonical(header))`.
- `sig = Ed25519(from_sk, "pw-signal-sig-v3" || canonical(header) || ciphertext)`.
- **Deterministic offerer/answerer tie-break**: when two peers on `room_channel`
  need to connect, the peer with lexicographically smaller `alias` acts as the
  WebRTC **offerer** (`I` in `AUTH`), and the peer with larger `alias` acts as
  the **answerer** (`R` in `AUTH`), preventing simultaneous-offer glare.
- On receipt: decrypt, verify `sig` against `from_pubkey`, verify
  `from_alias == alias(room_secret, peer_id(from_pubkey))`, verify `from_pubkey`
  is not in `KICK_CERT` banlist, verify membership (already known OR valid
  `member_add` chained to an existing member), and check monotonic `seq` per
  `from_alias`.
- The recipient immediately caches `sender_signal_pub` (authenticated by
  `from_pubkey`'s signature) and uses it to encrypt the SDP answer back — zero
  deadlock on join and zero trust in the relay.

### 11.3 Invite bootstrap (zero cleartext room metadata)

```
InviteToken   = "pw3_" || base32(room_id) || "." || base32(invite_id) || "." || base64url(secret)
InviteChannel = BLAKE3("pw-invite-v3" || room_id || invite_id)

InviteGrantBody = {             // domain: "pw-invite-grant-v3", wrapped in RawSignedEnvelope
  room_id: RoomId,
  invite_id: bytes .size 16,
  inviter_pubkey: PublicKey,
  expiry_ms: uint,
  max_uses: uint,
  invitee_pubkey: PublicKey / null,
}

InviteEnvelope = {
  v: uint,                      // 3
  nonce: bytes .size 24,
  ciphertext: bytes,            // XChaCha20-Poly1305(invite_key, nonce, canonical(JoinRequest), aad=v||invite_channel)
}

JoinRequest = {
  room_id: RoomId,
  invite_id: bytes .size 16,
  pubkey: PublicKey,
  enc_pubkey: EncPubKey,
  join_pub: EncPubKey,          // ephemeral X25519 key for JOIN_ACCEPT
  nonce: bytes .size 32,
  proof: bytes .size 32,        // HMAC-SHA256(invite_key, "pw-join-v3" || room_id || invite_id || pubkey || join_pub || nonce)
}

JoinAcceptEnvelope = {
  v: uint,                      // 3
  eph_pub: EncPubKey,
  nonce: bytes .size 24,
  ciphertext: bytes,            // XChaCha20-Poly1305(HKDF(X25519(eph_sk, join_pub)), canonical(JoinAccept))
}

JoinAccept = {
  room_id: RoomId,
  room_secret: bytes .size 32,
  genesis: RawSignedEnvelope,           // RoomGenesis (pins room_id)
  member_adds: [RawSignedEnvelope],     // includes the newly minted MemberAdd for the joiner
  bye_records: [RawSignedEnvelope],     // signed BYE records for departed members
  kick_certs: [BanEntry],
  signal_keys: [RawSignedEnvelope],     // PeerSignalKey records
  host_lease: RawSignedEnvelope / null,
  accepter_pubkey: PublicKey,
  signature: Signature,
}
```

- `InviteEnvelope` exposes **neither** `room_id` nor `invite_id` in cleartext;
  the relay routes solely by opaque `InviteChannel`.
- The inviter (or member holding the `InviteGrant`) verifies expiry, usage
  budget, optional `invitee_pubkey` binding, and `proof`, mints a signed
  `MemberAdd` (`RawSignedEnvelope`), and replies with `JoinAcceptEnvelope`.
- The joiner verifies `room_id == BLAKE3("pw-genesis-v3" ||
  genesis.raw_body_bytes)[0..16]`, verifies `genesis`, the `MemberAdd` chain,
  and `accepter_pubkey`'s signature, then subscribes to `room_channel` and
  connects directly to peers via `SignalEnvelope`.

### 11.4 Relay limits

- Max `SignalEnvelope` / `InviteEnvelope` / `JoinAcceptEnvelope` size: **32 KiB**.
- Max signaling throughput per alias: **64 KiB/s**.
- Bounded outbound queue per WebSocket connection (e.g., max 64 frames / 512 KiB
  in flight; excess dropped or disconnected with `RL_RATE_LIMITED` so slow
  receivers cannot OOM the relay).
- Idle timeout: **90 s** (clients ping every 30 s).
- Per-IP connection and channel quotas are operator-configurable.
- Zero disk DB, zero room history retention once disconnected, and zero media
  bytes routed through the relay.

---

## 12. Explicit scope boundaries

- The relay is untrusted for confidentiality and integrity, but it can still
  deny service, omit online aliases, and observe client IPs.
- Kicked peers are excluded by the verified `KICK_CERT` banlist at signaling
  and AUTH, not by key rotation (§4.4).
- A peer ID proves continuity of a local keypair, not real-world identity.
- PeerWatch does not provide anonymity against a global traffic observer.
