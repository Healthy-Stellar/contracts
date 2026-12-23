//! Reusable CID (Content Identifier) validation helpers.
//!
//! Mirrors the validation logic used by `patient-registry/src/validation.rs`
//! so that other crates (e.g. `dental-records`) can validate CIDs without
//! duplicating the rules.

use soroban_sdk::String;

/// Maximum accepted CID length in bytes.
pub const MAX_CID_LEN: usize = 512;

/// Minimum length of a `b`-prefixed (base32) CID.
pub const MIN_BASE32_CID_LEN: usize = 36;

/// Exact length of a base58 `Qm...` CIDv0.
pub const BASE58_CID_LEN: usize = 46;

/// Validate a CID provided as a Soroban `String`.
///
/// Returns `Ok(())` if the CID is well-formed, `Err(())` otherwise.
pub fn validate_cid(cid: &String) -> Result<(), ()> {
    let len = cid.len() as usize;
    if len == 0 || len > MAX_CID_LEN {
        return Err(());
    }

    let mut buf = [0u8; MAX_CID_LEN];
    cid.copy_into_slice(&mut buf[..len]);
    validate_cid_bytes(&buf[..len])
}

/// Validate a CID provided as raw bytes.
///
/// Accepted forms:
/// - `b`-prefixed CIDs (base32) of length >= 36
/// - base58 `Qm...` CIDs of length 46
/// - 34-byte `0x12 0x20` multihash values
///
/// Everything else is rejected.
pub fn validate_cid_bytes(bytes: &[u8]) -> Result<(), ()> {
    let len = bytes.len();
    if len == 0 || len > MAX_CID_LEN {
        return Err(());
    }

    // `b`-prefixed base32 CID (CIDv1).
    if bytes[0] == b'b' && len >= MIN_BASE32_CID_LEN {
        return Ok(());
    }

    // Base58 `Qm...` CID (CIDv0).
    if len == BASE58_CID_LEN && bytes[0] == b'Q' && bytes[1] == b'm' {
        return Ok(());
    }

    // 34-byte `0x12 0x20` multihash (sha2-256).
    if len == 34 && bytes[0] == 0x12 && bytes[1] == 0x20 {
        return Ok(());
    }

    Err(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::{Env, String};

    fn s(env: &Env, v: &str) -> String {
        String::from_str(env, v)
    }

    #[test]
    fn accepts_base32_prefixed_cid() {
        let env = Env::default();
        // 'b' + 35 chars => length 36
        let cid = s(&env, "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi");
        assert!(validate_cid(&cid).is_ok());
    }

    #[test]
    fn accepts_base58_qm_cid() {
        let env = Env::default();
        let cid = s(&env, "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG");
        assert_eq!(cid.len() as usize, BASE58_CID_LEN);
        assert!(validate_cid(&cid).is_ok());
    }

    #[test]
    fn accepts_multihash_bytes() {
        let mut bytes = [0u8; 34];
        bytes[0] = 0x12;
        bytes[1] = 0x20;
        assert!(validate_cid_bytes(&bytes).is_ok());
    }

    #[test]
    fn rejects_empty() {
        let env = Env::default();
        let cid = s(&env, "");
        assert!(validate_cid(&cid).is_err());
        assert!(validate_cid_bytes(&[]).is_err());
    }

    #[test]
    fn rejects_too_long() {
        let env = Env::default();
        let long = "b".repeat(MAX_CID_LEN + 1);
        let cid = String::from_str(&env, &long);
        assert!(validate_cid(&cid).is_err());
        assert!(validate_cid_bytes(long.as_bytes()).is_err());
    }

    #[test]
    fn rejects_short_b_prefix() {
        let env = Env::default();
        let cid = s(&env, "bshort");
        assert!(validate_cid(&cid).is_err());
    }

    #[test]
    fn rejects_wrong_length_qm() {
        let env = Env::default();
        let cid = s(&env, "QmShort");
        assert!(validate_cid(&cid).is_err());
    }

    #[test]
    fn rejects_arbitrary_bytes() {
        assert!(validate_cid_bytes(b"not-a-cid").is_err());
        assert!(validate_cid_bytes(&[0u8; 34]).is_err());
    }
}