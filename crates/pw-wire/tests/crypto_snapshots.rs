#![cfg(not(target_arch = "wasm32"))]

mod common;

#[test]
fn golden_crypto_snapshots() {
    insta::assert_snapshot!(
        "crypto_ed25519_signature",
        common::vector_crypto_ed25519_signature()
    );
    insta::assert_snapshot!("crypto_x25519_aead", common::vector_crypto_x25519_aead());
    insta::assert_snapshot!(
        "crypto_room_derivations",
        common::vector_crypto_room_derivations()
    );
    insta::assert_snapshot!(
        "crypto_auth_transcript",
        common::vector_crypto_auth_transcript()
    );
    insta::assert_snapshot!(
        "crypto_genesis_raw_signed_envelope",
        common::vector_crypto_genesis_raw_signed_envelope()
    );
    insta::assert_snapshot!(
        "crypto_signed_outer_envelope",
        common::vector_crypto_signed_outer_envelope()
    );
}
