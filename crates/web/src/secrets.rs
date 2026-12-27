use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// 256 random bits as hex. Only its hash is ever stored.
pub fn random_token() -> String {
    random_hex::<32>()
}

pub fn random_id() -> String {
    random_hex::<16>()
}

fn random_hex<const N: usize>() -> String {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system random source works");
    hex(&bytes)
}

pub fn hash(text: &str) -> [u8; 32] {
    hash_bytes(text.as_bytes())
}

pub fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn parse_hash(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !is_hex(text) {
        return None;
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

pub fn is_hex(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// The session token is random, so a hash with a fixed label is enough to bind this to it.
pub fn csrf_token(session_token: &str) -> String {
    hex(&hash(&format!("csrf:{session_token}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_round_trip() {
        let hashed = hash("token");
        assert_eq!(parse_hash(&hex(&hashed)), Some(hashed));
        assert_eq!(parse_hash(&"é".repeat(32)), None);
        assert_ne!(random_token(), random_token());
        assert_ne!(csrf_token("a"), hex(&hash("a")));
    }
}
