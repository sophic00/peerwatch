#![forbid(unsafe_code)]
//! Wire framing, normative types, Merkle integrity, and compile-time
//! typestates for `PeerWatch` v3 (`native` + `wasm32`).

pub mod cbor;
pub mod crypto;
pub mod envelope;
pub mod errors;
pub mod merkle;
pub mod signed;
pub mod types;
pub mod typestate;
