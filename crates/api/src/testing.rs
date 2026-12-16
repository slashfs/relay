//! Expected CBOR for the unit tests, parsed from diagnostic notation (RFC 8949, section 8) by `cbor-diag`, not by the encoder under test.

pub(crate) fn diag(text: &str) -> Vec<u8> {
    cbor_diag::parse_diag(text)
        .unwrap_or_else(|err| panic!("invalid diagnostic notation {text:?}: {err}"))
        .to_bytes()
}
