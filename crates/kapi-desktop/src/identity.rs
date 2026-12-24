//! Client half of the per-port server identity: the HMAC proof and
//! the local-control credential derived from the 32-byte secret in `server-<port>.key`.
use crate::runtime::{open_in, open_kapi_dir, private_file};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kapi_crypto::{Secret, SecretBytes};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::Path;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const DOMAIN: &[u8] = b"kapi-identity-v1";
const CONTROL_DOMAIN: &[u8] = b"kapi-local-control-v1";

pub fn encode(value: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(value)
}

/// Strict 43-character unpadded base64url of exactly 32 bytes (canonical).
pub fn decode(value: &str) -> Option<[u8; 32]> {
    if value.len() != 43 {
        return None;
    }
    let raw: [u8; 32] = URL_SAFE_NO_PAD.decode(value).ok()?.try_into().ok()?;
    (encode(&raw) == value).then_some(raw)
}

pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = Zeroizing::new([0u8; 64]);
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Zeroizing::new([0u8; 64]);
    let mut opad = Zeroizing::new([0u8; 64]);
    for i in 0..64 {
        ipad[i] = block[i] ^ 0x36;
        opad[i] = block[i] ^ 0x5c;
    }
    let mut inner = Sha256::new();
    inner.update(ipad.as_slice());
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad.as_slice());
    outer.update(inner);
    outer.finalize().into()
}

pub fn proof(secret: &[u8], nonce: &[u8], port: u16) -> [u8; 32] {
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(nonce);
    message.extend_from_slice(&port.to_be_bytes());
    hmac_sha256(secret, &message)
}

pub fn local_control_credential(secret: &[u8], port: u16) -> Secret<String> {
    let mut message = CONTROL_DOMAIN.to_vec();
    message.extend_from_slice(&port.to_be_bytes());
    let mac = Zeroizing::new(hmac_sha256(secret, &message));
    let encoded = Zeroizing::new(encode(&*mac));
    Secret::new(format!("kapi_local_{}", *encoded))
}

pub fn same(a: &[u8], b: &[u8]) -> bool {
    bool::from(a.ct_eq(b))
}

/// Reads `<runtime>/kapi/server-<port>.key` with the same safety checks as the reference.
pub fn read_secret(port: u16, runtime: Option<&Path>) -> io::Result<SecretBytes<32>> {
    if port == 0 {
        return Err(io::Error::other("Geçersiz port"));
    }
    let directory = open_kapi_dir(runtime, false)?;
    let fd = open_in(&directory, &format!("server-{port}.key"), libc::O_RDONLY, 0)?;
    if private_file(&fd)?.len() != 32 {
        return Err(io::Error::other("Güvensiz kimlik dosyası"));
    }
    let mut file = std::fs::File::from(fd);
    let mut secret = Zeroizing::new([0u8; 33]);
    let n = file.read(&mut *secret)?;
    if n != 32 {
        return Err(io::Error::other("Geçersiz kimlik dosyası"));
    }
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&secret[..32]);
    Ok(SecretBytes::new(std::mem::take(&mut *out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn hmac_matches_rfc4231_case_2() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn nonce_decoding_is_strict_and_credential_is_domain_separated() {
        assert!(decode(&encode(&[7u8; 32])).is_some());
        assert!(decode("short").is_none());
        // Non-canonical trailing bits are refused.
        let mut text = encode(&[0u8; 32]);
        text.replace_range(42.., "B");
        assert!(decode(&text).is_none());
        let secret = [3u8; 32];
        assert!(local_control_credential(&secret, 8765).starts_with("kapi_local_"));
        assert_ne!(
            local_control_credential(&secret, 8765).as_str(),
            local_control_credential(&secret, 8766).as_str()
        );
        assert_ne!(
            proof(&secret, &[1; 32], 8765),
            proof(&secret, &[2; 32], 8765)
        );
    }

    fn runtime(mode: u32) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let kapi = root.path().join("kapi");
        std::fs::create_dir(&kapi).unwrap();
        std::fs::set_permissions(&kapi, std::fs::Permissions::from_mode(mode)).unwrap();
        root
    }

    #[test]
    fn secret_file_must_be_private_and_exactly_32_bytes() {
        let root = runtime(0o700);
        let file = root.path().join("kapi/server-8765.key");
        std::fs::write(&file, [9u8; 32]).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            read_secret(8765, Some(root.path())).unwrap().bytes(),
            &[9u8; 32]
        );
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_secret(8765, Some(root.path())).is_err());
        std::fs::write(&file, [9u8; 31]).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(read_secret(8765, Some(root.path())).is_err());
        assert!(read_secret(0, Some(root.path())).is_err());
    }

    #[test]
    fn unsafe_directories_and_symlinks_are_refused() {
        let loose = runtime(0o755);
        assert!(read_secret(8765, Some(loose.path())).is_err());
        let root = runtime(0o700);
        let target = root.path().join("real.key");
        std::fs::write(&target, [1u8; 32]).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, root.path().join("kapi/server-8765.key")).unwrap();
        assert!(read_secret(8765, Some(root.path())).is_err());
        assert!(read_secret(8765, Some(Path::new("relative"))).is_err());
    }
}
