//! Sans-IO cryptography for the M5 login, proxy and signed-chat paths.
//!
//! This module owns only wire-format crypto: RSA-1024 key generation and PKCS#1 v1.5
//! decryption, the AES-128/CFB8 connection cipher, the signed server hash, random bytes,
//! and SHA-1/SHA-256 signature verification (plus test-only signing helpers). It performs
//! no I/O, needs no runtime and never touches the filesystem, the network or a clock.
//!
//! Behaviour follows ADR 0011 and the M5 login/chat research: the vanilla digest-data order and
//! `BigInteger`-style signed hex for the server hash, PKCS#1 v1.5 login decryption, and
//! SHA-1/SHA-256 profile signatures. This is a behaviour-only clean-room reimplementation; no
//! upstream source was copied.

use std::fmt;

use aes::Aes128;
use cfb8::cipher::KeyIvInit;
use cfb8::{Decryptor, Encryptor};
use rsa::pkcs8::{AssociatedOid, DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Encrypt, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha1::{Digest, Sha1};
use sha2::Sha256;

/// Failures of the sans-IO crypto operations. Messages never contain key material,
/// secrets or ciphertext.
#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    /// A key could not be generated, encoded or decoded.
    #[error("key operation failed")]
    Key,
    /// The operating system random source failed.
    #[error("random source failed")]
    Rng,
    /// RSA decryption failed (bad padding or an invalid ciphertext).
    #[error("decryption failed")]
    Decrypt,
    /// A signature could not be produced.
    #[error("signature operation failed")]
    Signature,
    /// An input had the wrong length for the operation.
    #[error("invalid input length")]
    Length,
}

/// The server's RSA-1024 key pair for one server start.
///
/// It is intentionally not `Clone`, and its [`fmt::Debug`] implementation prints only
/// `ServerKey(<redacted>)` so the private key can never reach a log.
pub struct ServerKey {
    private: RsaPrivateKey,
    public_der: Vec<u8>,
}

impl ServerKey {
    /// Generates a fresh RSA-1024 key pair using the OS random source.
    ///
    /// Key generation failure is a startup error in `plank-server`.
    pub fn generate() -> Result<Self, CryptoError> {
        let private =
            RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 1024).map_err(|_| CryptoError::Key)?;
        let public_der = RsaPublicKey::from(&private)
            .to_public_key_der()
            .map_err(|_| CryptoError::Key)?
            .as_bytes()
            .to_vec();
        Ok(Self {
            private,
            public_der,
        })
    }

    /// The public half as an X.509 `SubjectPublicKeyInfo` DER document.
    pub fn public_der(&self) -> Vec<u8> {
        self.public_der.clone()
    }

    /// Decrypts a PKCS#1 v1.5 ciphertext with the server's private key.
    pub fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if ciphertext.len() != self.private.n().bits().div_ceil(8) {
            return Err(CryptoError::Length);
        }
        self.private
            .decrypt(Pkcs1v15Encrypt, ciphertext)
            .map_err(|_| CryptoError::Decrypt)
    }
}

impl fmt::Debug for ServerKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServerKey(<redacted>)")
    }
}

/// The AES-128/CFB8 stream cipher for one connection direction pair.
///
/// The IV is the shared secret, matching the protocol. State persists across calls, so a
/// frame may be split at any TCP chunk boundary. It deliberately implements neither
/// [`fmt::Debug`] nor `Clone`.
pub struct Cfb8 {
    encryptor: Encryptor<Aes128>,
    decryptor: Decryptor<Aes128>,
}

impl Cfb8 {
    /// Creates the cipher with the 16-byte shared secret as both key and IV.
    pub fn new(secret: &[u8; 16]) -> Self {
        Self::with_iv(secret, secret)
    }

    /// Creates the cipher with an explicit IV.
    ///
    /// The 26.3 login uses `IV = key`; the 26.4 stream setup derives a separate IV per
    /// direction, and the published NIST vector also needs an explicit IV.
    pub fn with_iv(key: &[u8; 16], iv: &[u8; 16]) -> Self {
        Self::from_parts(key, iv, key, iv)
    }

    /// Creates the connection cipher from independent outbound and inbound halves.
    ///
    /// 26.4 derives one AES key and IV per direction, so the encryptor and decryptor
    /// no longer share a key.
    pub fn from_parts(
        outbound_key: &[u8; 16],
        outbound_iv: &[u8; 16],
        inbound_key: &[u8; 16],
        inbound_iv: &[u8; 16],
    ) -> Self {
        Self {
            encryptor: Encryptor::<Aes128>::new(outbound_key.into(), outbound_iv.into()),
            decryptor: Decryptor::<Aes128>::new(inbound_key.into(), inbound_iv.into()),
        }
    }

    /// Encrypts `buffer` in place, continuing the stream from the previous call.
    pub fn encrypt(&mut self, buffer: &mut [u8]) {
        self.encryptor.encrypt(buffer);
    }

    /// Decrypts `buffer` in place, continuing the stream from the previous call.
    pub fn decrypt(&mut self, buffer: &mut [u8]) {
        self.decryptor.decrypt(buffer);
    }
}

/// The signed hexadecimal SHA-1 used by the session server and the `key` packet.
///
/// The hash covers the server id, the secret bytes and the public key DER, in that order,
/// and is rendered as signed big-endian two's-complement hexadecimal. `server_id` is the
/// protocol's ASCII server-id token and is hashed as its UTF-8 bytes; non-ASCII ids are outside
/// this contract.
pub fn server_hash(server_id: &str, secret: &[u8], public_key_der: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(server_id.as_bytes());
    hash.update(secret);
    hash.update(public_key_der);
    signed_hex(&hash.finalize())
}

fn signed_hex(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    if digest.is_empty() {
        return "0".to_owned();
    }
    let negative = digest[0] & 0x80 != 0;
    let mut magnitude = digest.to_vec();
    if negative {
        for byte in &mut magnitude {
            *byte = !*byte;
        }
        let mut carry = true;
        for byte in magnitude.iter_mut().rev() {
            let (next, overflow) = byte.overflowing_add(u8::from(carry));
            *byte = next;
            carry = overflow;
            if !carry {
                break;
            }
        }
    }
    let first = magnitude
        .iter()
        .position(|byte| *byte != 0)
        .unwrap_or(magnitude.len());
    let mut hex = String::with_capacity((magnitude.len() - first) * 2);
    for byte in &magnitude[first..] {
        hex.push(char::from(HEX[usize::from(byte >> 4)]));
        hex.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    // The protocol drops leading zero *nibbles*, not just leading zero bytes.
    let digits = hex.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let mut out = String::with_capacity(1 + digits.len());
    if negative {
        out.push('-');
    }
    out.push_str(digits);
    out
}

/// Fills a fixed-size array from the OS random source.
///
/// A failure is a login/protocol error for the caller; this function never panics.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| CryptoError::Rng)?;
    Ok(bytes)
}

/// A player's public profile key, parsed from an X.509 `SubjectPublicKeyInfo` DER document.
#[derive(Clone, Debug)]
pub struct PlayerKey {
    key: RsaPublicKey,
}

impl PlayerKey {
    /// Parses an X.509 `SubjectPublicKeyInfo` DER document.
    pub fn parse(der: &[u8]) -> Result<Self, CryptoError> {
        RsaPublicKey::from_public_key_der(der)
            .map(|key| Self { key })
            .map_err(|_| CryptoError::Key)
    }

    /// Verifies a `SHA256withRSA` (PKCS#1 v1.5) signature over `payload`.
    ///
    /// Any parse or verification failure is `false`, never a panic.
    pub fn verify_sha256(&self, payload: &[u8], signature: &[u8]) -> bool {
        verify::<Sha256>(&self.key, payload, signature)
    }
}

/// Verifies a `SHA1withRSA` (PKCS#1 v1.5) signature with a public key DER document.
///
/// Any parse or verification failure is `false`, never a panic.
pub fn verify_sha1(public_key_der: &[u8], payload: &[u8], signature: &[u8]) -> bool {
    let Ok(key) = RsaPublicKey::from_public_key_der(public_key_der) else {
        return false;
    };
    verify::<Sha1>(&key, payload, signature)
}

fn verify<D>(key: &RsaPublicKey, payload: &[u8], signature: &[u8]) -> bool
where
    D: Digest + AssociatedOid,
{
    key.verify(
        Pkcs1v15Sign::new::<D>(),
        D::digest(payload).as_slice(),
        signature,
    )
    .is_ok()
}

/// Signs `payload` with a PKCS#8 DER private key for SHA1withRSA.
///
/// This exists for `plank-testkit` clients only and is not reachable from a production path.
#[doc(hidden)]
pub fn sign_sha1(private_key_der: &[u8], payload: &[u8]) -> Result<Vec<u8>, CryptoError> {
    sign::<Sha1>(private_key_der, payload)
}

/// Signs `payload` with a PKCS#8 DER private key for SHA256withRSA.
///
/// This exists for `plank-testkit` clients only and is not reachable from a production path.
#[doc(hidden)]
pub fn sign_sha256(private_key_der: &[u8], payload: &[u8]) -> Result<Vec<u8>, CryptoError> {
    sign::<Sha256>(private_key_der, payload)
}

fn sign<D>(private_key_der: &[u8], payload: &[u8]) -> Result<Vec<u8>, CryptoError>
where
    D: Digest + AssociatedOid,
{
    let key = RsaPrivateKey::from_pkcs8_der(private_key_der).map_err(|_| CryptoError::Key)?;
    key.sign(Pkcs1v15Sign::new::<D>(), D::digest(payload).as_slice())
        .map_err(|_| CryptoError::Signature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs8::{DecodePublicKey, EncodePrivateKey, EncodePublicKey};
    use rsa::rand_core::OsRng;
    use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("valid hex"))
            .collect()
    }

    fn private_key() -> (Vec<u8>, Vec<u8>) {
        let private = RsaPrivateKey::new(&mut OsRng, 1024).expect("test key generation");
        let private_der = private
            .to_pkcs8_der()
            .expect("encode test private key")
            .as_bytes()
            .to_vec();
        let public_der = RsaPublicKey::from(&private)
            .to_public_key_der()
            .expect("encode test public key")
            .as_bytes()
            .to_vec();
        (private_der, public_der)
    }

    #[test]
    fn cfb8_nist_f37_first_block_and_chunked_state() {
        // NIST SP 800-38A F.3.7, AES-128-CFB8, first plaintext block.
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c")
            .try_into()
            .expect("16-byte key");
        let iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f")
            .try_into()
            .expect("16-byte IV");
        let plain = hex("6bc1bee22e409f96e93d7e117393172a");
        let expected = hex("3b79424c9c0dd436bace9e0ed4586a4f");

        let mut one_shot = plain.clone();
        Cfb8::with_iv(&key, &iv).encrypt(&mut one_shot);
        assert_eq!(one_shot, expected, "one-shot CFB8 first block");

        let mut chunked = plain.clone();
        let mut cipher = Cfb8::with_iv(&key, &iv);
        let (first, rest) = chunked.split_at_mut(5);
        cipher.encrypt(first);
        cipher.encrypt(rest);
        assert_eq!(chunked, expected, "chunked CFB8 first block");

        let mut decrypted = chunked.clone();
        let mut cipher = Cfb8::with_iv(&key, &iv);
        let (first, rest) = decrypted.split_at_mut(5);
        cipher.decrypt(first);
        cipher.decrypt(rest);
        assert_eq!(decrypted, plain, "chunked CFB8 decrypt");
    }

    #[test]
    fn cfb8_new_uses_iv_equal_key() {
        // The production constructor sets IV = key. Expected value derived independently with
        // OpenSSL's AES-128-CFB8 for key = IV = 2b7e...4f3c.
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c")
            .try_into()
            .expect("16-byte key");
        let mut block = hex("6bc1bee22e409f96e93d7e117393172a");
        Cfb8::new(&key).encrypt(&mut block);
        let expected = hex("14118e0710eb1b4ca30ae2de24747efb");
        assert!(block == expected, "Cfb8::new must use IV = key");
    }

    #[test]
    fn server_hash_matches_notch_jeb_simon() {
        for (name, expected) in [
            ("Notch", "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"),
            ("jeb_", "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"),
            ("simon", "88e16a1019277b15d58faf0541e11910eb756f6"),
        ] {
            assert_eq!(
                server_hash(name, &[], &[]),
                expected,
                "server hash of {name}"
            );
        }
    }

    #[test]
    fn server_hash_uses_secret_then_public_key_der() {
        // Non-empty inputs pin the order: id, secret, then public key DER. The expected hash
        // was recomputed independently with SHA-1 over that exact concatenation.
        let secret: Vec<u8> = (0..16).collect();
        let der = hex("3082009e300d06092a864886f70d0101010500");
        assert_eq!(
            server_hash("plank", &secret, &der),
            "6b21e8c568ce2eb81a1e4a7eaf8039a22ad718e8"
        );
    }

    #[test]
    fn rsa_spki_encrypt_decrypt_round_trip() {
        let key = ServerKey::generate().expect("generate server key");
        let der = key.public_der();
        assert_eq!(der.len(), 162, "RSA-1024 SPKI DER length");

        let public = RsaPublicKey::from_public_key_der(&der).expect("parse SPKI");
        let secret = [0x5a; 16];
        let ciphertext = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &secret)
            .expect("encrypt secret");

        let decrypted = key.decrypt(&ciphertext).expect("decrypt secret");
        assert!(decrypted == secret, "decrypted secret differs");
    }

    #[test]
    fn sha1_and_sha256_signatures_verify_and_reject_tampering() {
        let (private_der, public_der) = private_key();
        let payload = b"plank signed payload";

        let sha1 = sign_sha1(&private_der, payload).expect("sign SHA-1");
        assert!(verify_sha1(&public_der, payload, &sha1));

        let mut bad_sha1 = sha1.clone();
        bad_sha1[0] ^= 0xff;
        assert!(!verify_sha1(&public_der, payload, &bad_sha1));
        assert!(!verify_sha1(&public_der, b"other payload", &sha1));

        let player = PlayerKey::parse(&public_der).expect("parse player key");
        let sha256 = sign_sha256(&private_der, payload).expect("sign SHA-256");
        assert!(player.verify_sha256(payload, &sha256));

        let mut bad_sha256 = sha256.clone();
        bad_sha256[0] ^= 0xff;
        assert!(!player.verify_sha256(payload, &bad_sha256));
        assert!(!player.verify_sha256(b"other payload", &sha256));
    }

    #[test]
    fn malformed_inputs_return_typed_errors_and_false() {
        let key = ServerKey::generate().expect("generate server key");
        assert!(matches!(key.decrypt(&[]), Err(CryptoError::Length)));
        assert!(matches!(PlayerKey::parse(b"junk"), Err(CryptoError::Key)));

        let public_der = key.public_der();
        assert!(!verify_sha1(b"junk", b"payload", &[0u8; 256]));
        assert!(!verify_sha1(&public_der, b"payload", &[]));
    }

    #[test]
    fn keygen_and_random_bytes_report_failure() {
        let key: Result<ServerKey, CryptoError> = ServerKey::generate();
        assert!(key.is_ok());

        let bytes: Result<[u8; 32], CryptoError> = random_bytes();
        let bytes = bytes.expect("random bytes");
        assert_eq!(bytes.len(), 32);

        assert!(matches!(
            sign_sha1(b"not a private key", b"payload"),
            Err(CryptoError::Key)
        ));
        assert!(matches!(
            sign_sha256(b"not a private key", b"payload"),
            Err(CryptoError::Key)
        ));
    }

    #[test]
    fn server_key_debug_is_redacted() {
        let key = ServerKey::generate().expect("generate server key");
        let debug = format!("{key:?}");
        assert_eq!(debug, "ServerKey(<redacted>)");
        assert!(!debug.contains("RsaPrivateKey"));
        assert!(!debug.contains("BEGIN"));
    }
}
