#![cfg(not(target_arch = "wasm32"))]

mod common;

#[test]
fn golden_canonical_cbor_snapshots() {
    insta::assert_snapshot!("caps_default", common::vector_caps_default());
    insta::assert_snapshot!("segment_entry", common::vector_segment_entry());
    insta::assert_snapshot!("envelope_unsigned", common::vector_envelope_unsigned());
    insta::assert_snapshot!("envelope_signed", common::vector_envelope_signed());
    insta::assert_snapshot!(
        "envelope_signing_preimage",
        common::vector_envelope_signing_preimage()
    );
    insta::assert_snapshot!(
        "canonical_edge_values",
        common::vector_canonical_edge_values()
    );
}
