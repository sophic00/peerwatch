---
tier: design
---

# Synchronization — Lockstep Playback & PI Control

Everyone in the room watches the same frame at the same moment. Normative
`SYNC` / `START_AT` / `CONTROL_REQ` formats and host-loss rules live in
[protocol.md](../spec/protocol.md) §5 and §7.5.

---

## 1. Single clock authority per term

At any instant, exactly one peer — the **Host** holding the current
`HostLease(stream_id, term)` — is the authoritative clock:

- The Host broadcasts `SYNC { stream_id, term, seq, play_epoch, t_media_ms,
  state: PLAY | PAUSE, rate }` every **1 s** and **immediately** on any
  play/pause/seek/rate event, incrementing monotonic `play_epoch` on every
  transition.
- In **`DEMOCRATIC`** mode, only the Host's transport controls change the room
  clock.
- In **`COLLABORATIVE`** mode, any member may send `CONTROL_REQ { stream_id,
  term, action }` to the Host; the Host validates and applies it, then
  immediately broadcasts the new authoritative `SYNC`. Single-clock simplicity
  is preserved in both modes.
- A `SYNC` from a non-host or stale term is rejected as an authority violation
  (`PW_AUTHORITY_VIOLATION`).

---

## 2. Estimating host time locally (sliding-window min-delay filter)

`SYNC` carries **no** Host wall clock. Followers estimate the Host's media
position purely against their own monotonic clock:

1. `PING`/`PONG` every 5 s maintains `minRTT` (minimum RTT over the last 30 s,
   isolating pure propagation delay). One-way delay ≈ `minRTT / 2`.
2. When `state == PLAY` at host playback rate `R` (typically `1.0`), each
   incoming `SYNC` received at monotonic time `t_local` implies a media-clock
   origin offset:
   ```
   offset_sample = (t_media + R · minRTT / 2) − R · t_local
   ```
3. To suppress transient Wi-Fi/SCTP jitter on individual `SYNC` packets, the
   follower maintains a sliding window of the last 8 `offset_sample`s (while
   continuous `PLAY` at constant `R` holds) and tracks the **median / filtered
   offset** `ô`:
   ```
   r(t) = ô + R · t_local          (when state == PLAY)
   r(t) = t_media                  (when state == PAUSE)
   ```
4. **Exact discontinuity detection via `play_epoch`**: whenever `START_AT`
   arrives or `sync.play_epoch != last_play_epoch` (any Host play/pause/seek/rate
   transition), the sliding window resets immediately to the fresh sample — no
   heuristic jump guessing required.
5. **Freeze `r(t)` on Host stall or Pause & Drain**: if the current Host emits
   `STALL_NOTICE`, or if the Host disconnects and the room enters Pause & Drain
   (§6), followers freeze `r(t)` at the last known `t_media` (stop extrapolating
   `+ R · t_local`) so the reference clock does not run away ahead of actual
   playable media.

This needs zero wall-clock synchronization between machines; residual error is
RTT path asymmetry (typically 5–25 ms).

---

## 3. Following the clock: retuned PI controller

```
e(t)    = x_local(t) − r(t)                         // >0 means follower is ahead
ê(t)    = EWMA(e, α = 0.25)                         // smooth measurement jitter
rate(t) = clamp( R · (1 − Kp·ê(t) − Ki·∫ê dt), 0.95·R, 1.05·R )
```

### 3.1 Human-tuned gains (critically damped, imperceptible)

- **Critical damping** (`ζ = 1`, zero overshoot): `Ki = Kp² / 4`, envelope time
  constant `τ = 2 / Kp`.
- **Selected gains**: **`Kp = 0.30`**, **`Ki = 0.0225`** → `τ ≈ 6.67 s`.
- **50% step reduction time**: `2 · 1.678 / 0.30 ≈ 11.2 s` — fast enough that
  small hiccups vanish cleanly within seconds.
- **Imperceptible rate clamp**: **±5%** (`[0.95, 1.05]` relative to `R`).
  HTML5 `video.playbackRate` (`preservesPitch = true`) sounds completely
  natural within ±5%.
- **Steady-state skew cancellation**: an audio crystal running 0.1% fast
  (`ρ = 0.001`) manufactures 3.6 s/hour of drift. The integral term accumulates
  to cancel `ρ` exactly, driving steady-state error to ~0 (bounded only by RTT
  noise, ~10–30 ms).

### 3.2 Operating rules

- **Hard-seek threshold**: if `|e| > 2.0 s` (post-stall, host seek,
  return-to-live), perform a **hard seek** to `r(t)` (snapped to the nearest
  segment keyframe), reset the integrator, and resume PI tracking.
- **Anti-windup**: integrate `ê` only while `|e| < 1.5 s` and the rate output
  is not clamped.
- **Host paused**: followers pause and snap once if `|x_local − t_media| > 0.3 s`;
  PI disengages until `PLAY`.
- **PI `dt_s` clamping & background tabs**: clamp `dt_s` in every PI step
  (e.g., `dt_s ≤ 0.5 s`) so timer pauses or GC spikes cannot wind up the
  integrator. When browser Page Visibility hides the tab, mark `PRESENCE =
  AWAY` and suspend PI rate updates; upon tab return, perform one clean
  resync/hard-seek to `r(t)` and reset the integrator.
- **Autoplay gate**: if the browser blocks unmuted `video.play()`
  (`L_PLAYER_AUTOPLAY_BLOCKED`), `web/` displays an explicit **"Click to join /
  unmute"** gate and snaps to `r(t)` once the user interacts.
- **Position feedback & stale callback filtering**: MSE (`timeupdate` + 50 ms
  timer) reports position at ≥ 10–20 Hz. Every `PlayerCommand` and `PlayerEvent`
  carries `(player_gen, op_token)` so late browser callbacks from superseded
  seeks or streams are ignored cleanly.

---

## 4. Buffer awareness

- If playable buffer ahead drops below **2 s**, the follower pauses locally,
  marks `PRESENCE = BUFFERING`, emits `STALL_NOTICE`, and elevates the
  scheduler's `URGENT` window.
- Once **≥ 4 s** is buffered, playback resumes (hard-seeking back to `r(t)` if
  `|e| > 2.0 s`).

---

## 5. Free-roam

Any viewer may pause locally or scrub back/forward without affecting anyone
else:

```
FOLLOWING ──local pause/seek──► FREE_ROAM
FREE_ROAM ──"Return to live"──► FOLLOWING (hard seek to r(t), PI reset)
```

In `FREE_ROAM`, incoming `SYNC` messages update `r(t)` silently so the UI shows
exact delta ("1:18 behind live"), while the scheduler centers `URGENT`/`WINDOW`
around the roamer's own playhead. Roamers remain full uploading and voting
swarm members.

---

## 6. Host loss: Pause & Drain

PeerWatch v1 intentionally does **not** implement automatic host takeover.

```mermaid
stateDiagram-v2
    [*] --> Playing
    Playing --> Draining: Host lost (ICE/consent timeout or signed BYE)
    Draining --> Idle: buffered frontier drained -> pause cleanly (HostLost)
    Idle --> Playing: Democratic fresh PROPOSAL vote -> HOST_LEASE(term+1)
    Idle --> Playing: Collaborative next QueueClaim -> HOST_LEASE(term+1)
```

1. **Detect loss & freeze `r(t)`**: when the Host's connection fails
   (`IceFailed` / `ConsentExpired`) or sends a signed `BYE`, peers clear the
   active host clock (`HostChanged { host: None, reason: HostLost }`), freeze
   `r(t)` extrapolation so the target clock does not run away, and transition
   the stream to **Draining**.
2. **Drain verified frontier**: followers continue playing verified segments
   already buffered in the swarm up to the furthest contiguous verified
   frontier, then pause cleanly at the frontier (`StreamEnded { reason:
   HostLost }`). No peer takes over the orphaned stream's clock or manifest.
3. **Resume cleanly**:
   - In **`DEMOCRATIC`** mode, any member initiates a fresh
     `PROPOSAL(PLAY_VIDEO)` vote (evaluated over admitted-minus-`BYE` voters);
     on strict-majority `VoteCertificate`, the winner mints
     `HOST_LEASE(term + 1)` and starts the new session.
   - In **`COLLABORATIVE`** mode, the owner of the next unplayed `QueueEntry`
     advances the shared queue and claims `HOST_LEASE(term + 1)` via
     `QueueClaim` (or any member queues a replacement video).
   - If the original Host reconnects, they re-enter normally and may propose or
     queue a fresh stream.
