# PeerWatch

Serverless, peer-to-peer watch party for 5–16 friends. No media server, no accounts, no persistent server state.

```
Browser App (web/ + WASM + WebRTC + MSE) ◄──┐
                                            ├── encrypted P2P WebRTC mesh
Native Daemon (str0m + ffmpeg + local UI) ◄─┘
```

## Features

- **Zero-account rooms:** Multi-member expiring invites, P2P text chat, majority-vote kicks.
- **Dual modes:** **Democratic** (vote per video) or **Collaborative** (shared queue & controls).
- **Local media:** Native `ffmpeg` remux / live HW transcode-ahead + WebVTT subtitles; browser MP4/WebM sharing via JS transmux.
- **Swarm & sync:** BitTorrent-style 32 KiB Merkle-verified blocks, smooth PI clock sync, Free-Roam, Pause & Drain on host disconnect.
- **Two v1 clients:** Zero-install Browser App or Native Daemon serving the same `web/` UI locally (`mpv`, TUI, Tauri, voice deferred to v2).

## Workspace layout (7 crates)

- `crates/pw-wire` — CBOR framing, raw signed envelopes, wire schemas, relay frames (`native` + `wasm32`)
- `crates/pw-core` — pure Sans-I/O protocol, CRDT room state, scheduler, sync (`native` + `wasm32`)
- `crates/pw-wasm` — browser Web Worker shell & OPFS cache
- `crates/pw-node` — native `str0m` WebRTC, `ffmpeg`, atomic disk store, secure local web UI server
- `crates/pw-cli` — `peerwatch` daemon & `doctor` CLI
- `crates/pw-relay` — nonpersistent in-memory WebSocket signaling + ephemeral TURN creds
- `crates/pw-sim` — deterministic multi-peer simulator
- `web/` — shared MSE web UI · `docs/` — architecture & protocol specs ([start here](docs/README.md))

## Checks

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 scripts/lint_invariants.py
python3 scripts/gen_catalog.py --check
```

## License

MIT — see [LICENSE](LICENSE).
