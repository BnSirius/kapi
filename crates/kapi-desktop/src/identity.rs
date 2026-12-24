//! Client half of the per-port server identity: re-exported from [`kapi_crypto::local_identity`]
//! so the wire format and private runtime directory checks live in one place.
pub use kapi_crypto::local_identity::{
    decode_nonce as decode, encode_b64url as encode, hmac_sha256, local_control_credential, proof,
    read_secret, same_bytes as same, ClientIdentity,
};
