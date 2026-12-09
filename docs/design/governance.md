---
tier: design
---

# Governance — CRDT Room State, Dual Modes, and Kicks

A PeerWatch room has **no privileged admin roles**. The room creator holds no
special powers after signing `RoomGenesis`; the current Host holds only clock
and manifest authority for `(stream_id, term)`. Normative schemas live in
[protocol.md](../spec/protocol.md) §5.

---

## 1. Self-verifying CRDT room state (raw signed envelopes)

Durable room facts are not owned by a single Host snapshot — they are an
append-only join-semilattice of self-verifying records synchronized via
`STATE_DIGEST` and `STATE_SYNC`.

Every CRDT and authority record travels and is gossiped as a
**`RawSignedEnvelope { raw_body_bytes, signature }`** (defined in `pw-wire`).
Receivers verify signatures directly over `raw_body_bytes` and retain/gossip
the exact wire bytes without lossy decode/re-encode cycles.

| Fact | Signed by | Merge rule |
|---|---|---|
| `RoomGenesis` | creator | unique per genesis-pinned `room_id = BLAKE3("pw-genesis-v3" \|\| raw_body_bytes)[0..16]` |
| `MemberAdd` | any admitted member | set union (valid chain from genesis) |
| `ByeRecord` | departing member | set union (`PW_NORMAL` prunes peer from eligible voters) |
| `KickCertificate` (`BanEntry`) | strict majority of eligible voters | set union (self-verifying — no Host can omit a ban) |
| `PeerSignalKey` | the peer itself | max `seq` per `peer_pubkey` |
| `HostLease` | Host + `VoteCertificate \| QueueClaim` | max `term`; conflicting valid leases at the same `term` halt with a governance fault (§4) |
| `QueueAdd` / `QueueRemove` | authoring peer (`COLLABORATIVE` mode) | add/remove set ordered by `(lamport, entry_id)` |

Every peer computes the identical membership, banlist, departed set, queue,
and active Host from the union of valid raw signed envelopes, making partition
heal and late joins associative, commutative, and idempotent.

---

## 2. Admitted-minus-`BYE` quorum

Strict majority (`approvals > |EligibleVoters| / 2`) for both `PLAY_VIDEO` and
`KICK` proposals is evaluated strictly over the CRDT-derived eligible voter set:

```
EligibleVoters = AdmittedMembers \ BannedMembers \ DepartedMembers(signed BYE)
```

- **No proposer-frozen connectivity snapshots**: proposals do not carry a
  proposer-chosen peer subset, so a partitioned or malicious proposer cannot
  cherry-pick a tiny subset of peers to fabricate a "majority".
- **Clean exit pruning**: when a member leaves cleanly, its signed
  `BYE(PW_NORMAL)` is gossiped as a `ByeRecord` in CRDT room state and
  immediately removes that peer from `EligibleVoters` for subsequent tallies.
- **Honest liveness tradeoff**: a peer that crashes abruptly without sending
  `BYE` remains in `EligibleVoters` until it reconnects (or the remaining
  connected members still exceed 50% of `EligibleVoters`). This prioritizes
  safety against split-brain and forged quorums over unilateral minority
  progress; if permanent crashes drop connected members to ≤ 50%, the group
  starts a fresh room.

---

## 3. Dual room modes

Set once in `RoomGenesis.mode` (and cryptographically pinned into `room_id`)
when creating a room:

### 3.1 `DEMOCRATIC` mode (default)

- Starting a video requires a `PROPOSAL(PLAY_VIDEO)` broadcast, optional
  `PROPOSAL_COMPAT` checks, signed `VOTE`s, and a strict-majority
  `VoteCertificate` over `EligibleVoters`.
- On passage, the proposer publishes `HOST_LEASE(term+1)` with the
  `VoteCertificate`, distributes `MANIFEST_HEAD` + chunks, runs the buffering
  gate (`READY` from peers or 20 s cap), and broadcasts `START_AT`.
- Only the current Host's play/pause/seek/rate controls drive `SYNC`.
- On Host disconnect, peers use **Pause & Drain** ([sync.md](sync.md) §6) and
  open a fresh `PROPOSAL(PLAY_VIDEO)` vote to resume.

### 3.2 `COLLABORATIVE` mode (shared queue & controls)

Designed for trusted friend groups binge-watching episodes without voting on
every file:

- Any connected member may enqueue a local file via `QUEUE_ADD` (including its
  initial `ManifestHead` and pipeline info) or remove their own entry via
  `QUEUE_REMOVE`.
- When the room is idle, the current stream reaches `Ended`, or a Pause & Drain
  host loss finishes, the owner of the next unplayed `QueueEntry` claims
  `HOST_LEASE(term+1)` with `authority: QueueClaim { entry_id, prev_stream_ended }`,
  runs the buffering gate, and starts playback automatically.
- Any member may click Play / Pause / Seek / Rate: their client sends a signed
  `CONTROL_REQ` to the current Host, which updates playback and emits the
  authoritative `SYNC`. (Clock authority stays single-leader so playback never
  desyncs.)
- `KICK` still requires a strict-majority `VoteCertificate` over
  `EligibleVoters` in both modes.

---

## 4. Proposals, votes, and explicit governance faults

- One key = one vote per `proposal_id`; votes are non-changeable and stored
  inside `VoteCertificate` as verbatim `RawSignedEnvelope`s.
- A `VoteCertificate` containing two votes from the same `voter_pubkey` is
  **invalid** and rejected outright.
- **No silent tie-breaking**: PeerWatch never silently resolves conflicting
  authority claims by arrival order or lexicographically smallest hash.
  - **Voter equivocation**: observing two distinct valid signed `Vote`
    envelopes from the same `voter_pubkey` for the same `proposal_id` voids
    that voter's votes for the round, records an authority strike
    (`PW_AUTHORITY_VIOLATION` / `PW_GOVERNANCE_FAULT`), and surfaces the
    conflicting raw signed envelopes as cryptographic evidence.
  - **Conflicting valid certificates or leases**: observing two conflicting
    valid `VoteCertificate`s for the same `proposal_id`/round or two distinct
    valid `HostLease` envelopes for the same `term` **halts that round/term**
    with an explicit `UiEvent::GovernanceFault`, stops accepting host-only
    commands for the faulted term, and gossips the conflicting envelopes via
    `STATE_SYNC` so every honest peer halts consistently.

---

## 5. Kicks vs local cryptographic bans

- **Social removal (`KICK`)**: passes via strict-majority `VoteCertificate`
  (`KickCertificate`). Every member inserts `BanEntry` into its CRDT banlist,
  closes the connection with `BYE(PW_BANNED)`, drops future signaling from that
  peer, and rejects future `AUTH` from its key ([identity.md](identity.md) §3).
- **Cryptographic offenses (bad `BLOCK` Merkle proof, invalid signature)**:
  never wait for a vote — the witnessing peer applies an **instant local ban**
  immediately over the authenticated DTLS connection. If the offender continues
  misbehaving toward others, the room can initiate a standard `KICK` vote.
