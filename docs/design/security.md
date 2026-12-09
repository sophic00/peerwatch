---
tier: design
---

# Security & Threat Model

PeerWatch targets **small groups of 5–16 people who know each other** watching
local video over an adversarial internet. This document defines our adversaries,
defense layers, and honest boundaries. Normative rules live in
[protocol.md](../spec/protocol.md) §4–§11.

---

## 1. Adversaries

- **A. Internet outsider**: no invite, tries to discover/join/snoop on rooms.
- **B. Relay operator**: runs `pw-relay`, sees WebSocket connections, opaque
  channel hashes, aliases, packet sizes, timing, and IPs.
- **C. Network MITM / ISP**: observes or tampers with traffic between peers.
- **D. Malicious room member**: holds a valid invite and `room_secret`, tries
  to poison video bytes, spoof clock/host authority, equivocate votes, or DoS.
- **E. Malicious content**: crafted media file targeting `ffmpeg` or MSE
  parsers.
- **F. Browser XSS & malicious web tab**: same-origin script reading IndexedDB
  keys, or a hostile browser tab attempting DNS rebinding / cross-site
  WebSocket hijacking against the native daemon's `127.0.0.1` UI server.

---

## 2. Defense layers

| Layer | Mechanism | Defeats |
|---|---|---|
| L0 Transport | DTLS 1.2/1.3 (ephemeral forward-secret certs via `str0m`/WebRTC) | C, A, passive capture |
| L1 Admission | Genesis-pinned `room_id`, signed expiring `InviteGrant`, zero-cleartext `InviteEnvelope` | A, B |
| L2 Signaling | Per-message ephemeral X25519 + XChaCha20-Poly1305 `SignalEnvelope` + self-signed `PEER_SIGNAL_KEY` + relay-minted ephemeral TURN creds | B (SDP/MITM), D (snooping), TURN secret leak |
| L3 Identity | Ed25519 + single-signature DTLS-bound `AUTH` + raw signed `MemberAdd` chain | D (impersonation), B (splice) |
| L4 Authority | Raw signed CRDT envelopes, admitted-minus-`BYE` quorum, `HostLease(term)` (`VoteCertificate \| QueueClaim`), explicit governance faults | D (clock/banlist/vote/snapshot forgery) |
| L5 Content | Per-block BLAKE3 Merkle proof against `segment_root` (immutable monotonic `seg_index`) | D (data poisoning) |
| L6 Availability | Pre-allocation CBOR/fMP4/EBML caps, dual time+byte transcode throttle + clean process kill, bounded relay queues, token buckets, strike ladder, aggregate SCTP pacing | D (flood/OOM/bufferbloat) |
| L7 Social | Majority `KICK` certificates + persistent CRDT banlist | D (griefing) |
| L8 Local UI | `127.0.0.1` bind, `#token=` fragment → short-lived session cookie/header, strict `Host`/`Origin`/CSP, no permissive CORS, one active playback tab | F (DNS rebinding, CSWSH, token leakage) |

---

## 3. Authentication vs authorization

An Ed25519 signature proves *who* sent a message, never *whether they have
authority*. Every receiver enforces:

- `SYNC`, `START_AT`, `MANIFEST_HEAD/APPEND/FINAL` → must match current
  non-faulted `HostLease` (`host_pubkey`, `stream_id`, `term`) with monotonic
  `seq`.
- `CONTROL_REQ`, `QUEUE_ADD`, `QUEUE_REMOVE` → valid only when
  `genesis.mode == COLLABORATIVE` (pinned into `room_id`).
- `PROPOSAL` / `VOTE_CERT` → evaluated strictly over `Admitted \ Banned \
  Departed(signed BYE)` (no proposer-frozen connectivity snapshots);
  conflicting valid certificates or leases halt the round/term with an explicit
  governance fault.
- `KICK_NOTICE` → must carry a verified majority `KickCertificate`.
- `BLOCK` → must verify against a known `segment_root` with exact expected
  block length; invalid block → **instant local ban** of the sender.

---

## 4. Per-adversary analysis and honest limitations

- **Relay operator (B)**: `pw-relay` is nonpersistent and in-memory only (zero
  disk DB, zero room history, zero media). It sees opaque `channel` hashes,
  per-room `alias`es, ephemeral `eph_pub`, sizes, timing, and client IPs. It
  cannot read `room_id`, `invite_id`, SDP, ICE candidates, media, or chat, and
  cannot substitute `signal_pub` (keys are self-signed by peers and never
  sourced from the relay). Keeping the `coturn` `use-auth-secret` master key on
  `pw-relay` and minting short-lived ephemeral TURN credentials prevents client
  binaries or web bundles from ever exposing the master TURN secret.
  *Residual*: the relay can deny service, omit online aliases, or log client
  IPs.
- **Kicked peer (D)**: because v3 uses **Option B** (no `room_secret`
  rotation and no relay lobby), the load-bearing barrier is the CRDT
  `KickCertificate` banlist enforced by honest peers at both signaling receipt
  and `AUTH` ([identity.md](identity.md) §3). Every honest peer permanently
  refuses the banned keypair. All P2P and signaling traffic remains
  forward-secret via ephemeral DTLS and ephemeral X25519.
- **Malicious content (E)**: all v1 playback runs inside the browser's
  sandboxed MSE media pipeline. For native ingestion (`ffmpeg`/`ffprobe`),
  `pw-node` enforces strict pre-allocation box/EBML parser limits
  ([protocol.md](../spec/protocol.md) §9.1), invokes `ffmpeg`/`ffprobe` via
  argument vectors only (never a shell), drains `stderr` into a 64 KiB ring
  buffer, caps transcode read-ahead by both time (120 s) and bytes/RAM, and
  cleanly kills and reaps subprocesses on stop, seek-restart, or drop.
- **Browser XSS & hostile localhost tabs (F)**: Browser App private keys live
  in Worker-only IndexedDB under a strict CSP (`script-src 'self'`, no remote
  scripts, no `eval`). The Native Daemon local Web UI boots via URL fragment
  (`#token=...`, never `?token=...`), strips the hash immediately and exchanges
  it for a short-lived session cookie/header, enforces strict `Host` and
  `Origin` checks, ships a restrictive CSP with zero permissive CORS, and
  allows only one active playback tab.
- **Scope limits**: no anonymity against global traffic analysis; no BFT
  protection against a colluding strict majority of the room; a member who
  leaks `room_secret` or mints Sybil invites is a social/invite-hygiene issue.
