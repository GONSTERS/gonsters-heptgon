//! How `heptgond` shows that it holds its API token, before a client sends the token or a
//! password to whatever listens on the port (NFR-06).

use sha2::{Digest as _, Sha256};

/// The bytes of a nonce, written as hex.
pub const NONCE_HEX: usize = 32;

/// HMAC-SHA256 of `key` and `message` (RFC 2104), as lower case hex.
fn hmac_hex(key: &[u8], message: &[u8]) -> String {
    let mut block = [0_u8; 64];
    if key.len() > block.len() {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let pad = |with: u8| block.map(|b| b ^ with);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize();
    outer.iter().map(|b| format!("{b:02x}")).collect()
}

/// The answer to `nonce` of a daemon that holds `token`. `None` if `nonce` is not
/// [`NONCE_HEX`] hex digits.
#[must_use]
pub fn proof(token: &str, nonce: &str) -> Option<String> {
    if nonce.len() != NONCE_HEX || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // The prefix keeps this apart from every other use of the token.
    let message = format!("heptgon-api-proof:{nonce}");
    Some(hmac_hex(token.as_bytes(), message.as_bytes()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_mac_is_hmac_sha256_of_rfc_4231() {
        assert_eq!(
            hmac_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hmac_hex(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            ),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn only_a_nonce_of_32_hex_digits_is_answered() {
        let nonce = "0123456789abcdef0123456789ABCDEF";
        assert_eq!(proof("t", nonce).unwrap().len(), 64);
        assert_ne!(proof("t", nonce), proof("u", nonce));
        for bad in ["", "12", &"g".repeat(32), &"a".repeat(33)] {
            assert!(proof("t", bad).is_none(), "{bad}");
        }
    }
}
