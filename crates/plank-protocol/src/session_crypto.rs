//! The 26.4 login key exchange and stream setup, as pure functions.
//!
//! A 26.4 server sends a random `salt`, its X25519 public key, and whether the
//! client must authenticate. Both sides perform X25519, derive four keys with
//! HKDF-SHA256, and derive one AES-128/CFB8 IV per direction from the integrity
//! digest. The same module serves the server (`plank-net`) and the headless
//! client (`plank-testkit`); it performs no I/O and owns no runtime.
//!
//! The wire contract was measured from the 26.4 server's class metadata and
//! from a captured exchange; the exact labels and digest inputs are documented
//! on each function. This is a clean-room description of the behaviour, not a
//! copy of the game's code.

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::crypto::{Cfb8, CryptoError, random_bytes};

/// The X.509 `SubjectPublicKeyInfo` prefix of an X25519 public key.
///
/// X25519 is `id-X25519` in the `id-ecPublicKey` family; the DER document is this
/// 12-byte prefix followed by the 32 raw key bytes.
pub const X25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];

/// The fixed 24-byte half of the HKDF salt (the other half is the packet's `salt`).
const HKDF_SALT: [u8; 24] = [
    0x2c, 0x57, 0xd3, 0x11, 0xd9, 0xda, 0xf2, 0x87, 0x73, 0x38, 0x2f, 0x89, 0x2c, 0x0a, 0x48, 0xfc,
    0x5e, 0x4a, 0xc3, 0x55, 0x53, 0x3c, 0x9a, 0x90,
];

/// Which end of the connection owns a key or cipher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The server.
    Server,
    /// The client.
    Client,
}

/// Facts both peers put into the key derivation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionCommonInfo {
    /// The network protocol version (778 for 26.4).
    pub protocol_version: i32,
    /// The random salt from the server's `key` packet.
    pub salt: i64,
    /// Whether the server asked the client to authenticate with the session service.
    pub authentication_requested: bool,
}

impl SessionCommonInfo {
    /// The bytes this info contributes to the integrity digest: protocol, `+`, salt, `+`,
    /// then `1` for an authenticated session or `2` for an offline one.
    fn update_digest(&self, mac: &mut Hmac<Sha256>) {
        mac.update(&self.protocol_version.to_be_bytes());
        mac.update(b"+");
        mac.update(&self.salt.to_be_bytes());
        mac.update(b"+");
        mac.update(&[if self.authentication_requested { 1 } else { 2 }]);
    }
}

/// One peer's name and X25519 public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicPeerInfo {
    /// The player name for a client, `server` for the server.
    pub name: String,
    /// The raw 32-byte X25519 public key.
    pub public_key: [u8; 32],
}

impl PublicPeerInfo {
    /// Parses an X.509 `SubjectPublicKeyInfo` DER document.
    pub fn from_der(name: impl Into<String>, der: &[u8]) -> Result<Self, CryptoError> {
        let key = der
            .strip_prefix(X25519_SPKI_PREFIX.as_slice())
            .ok_or(CryptoError::Key)?;
        let public_key: [u8; 32] = key.try_into().map_err(|_| CryptoError::Key)?;
        Ok(Self {
            name: name.into(),
            public_key,
        })
    }

    /// The X.509 `SubjectPublicKeyInfo` DER document.
    pub fn to_der(&self) -> Vec<u8> {
        let mut der = Vec::with_capacity(X25519_SPKI_PREFIX.len() + 32);
        der.extend_from_slice(&X25519_SPKI_PREFIX);
        der.extend_from_slice(&self.public_key);
        der
    }

    /// The bytes this peer contributes to the integrity digest: name, `+`, public key DER.
    fn update_digest(&self, mac: &mut Hmac<Sha256>) {
        mac.update(self.name.as_bytes());
        mac.update(b"+");
        mac.update(&self.to_der());
    }
}

/// An X25519 key pair for one login.
///
/// The private half stays inside this type: it implements neither `Debug` nor
/// `Clone`, and no accessor returns it.
pub struct SessionKeyPair {
    secret: StaticSecret,
}

impl SessionKeyPair {
    /// Generates a fresh key pair from the OS random source.
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self::from_secret(random_bytes::<32>()?))
    }

    /// Builds a key pair from 32 secret bytes (X25519 clamps them during use).
    pub fn from_secret(secret: [u8; 32]) -> Self {
        Self {
            secret: StaticSecret::from(secret),
        }
    }

    /// The raw public key.
    pub fn public_key(&self) -> [u8; 32] {
        PublicKey::from(&self.secret).to_bytes()
    }

    /// The public key as X.509 `SubjectPublicKeyInfo` DER.
    pub fn public_key_der(&self) -> Vec<u8> {
        let mut der = Vec::with_capacity(X25519_SPKI_PREFIX.len() + 32);
        der.extend_from_slice(&X25519_SPKI_PREFIX);
        der.extend_from_slice(&self.public_key());
        der
    }

    /// The X25519 shared secret with a peer's raw public key.
    pub fn shared_secret(&self, peer: &[u8; 32]) -> [u8; 32] {
        self.secret
            .diffie_hellman(&PublicKey::from(*peer))
            .to_bytes()
    }
}

/// The four derived keys and the two IVs of one 26.4 connection.
///
/// `A` is always the server and `B` the client, whichever side derived the
/// keys, so both sides compute the same strings.
pub struct SessionKeys {
    common: SessionCommonInfo,
    peer_a: PublicPeerInfo,
    peer_b: PublicPeerInfo,
    stream_a_to_b: [u8; 16],
    stream_b_to_a: [u8; 16],
    auth_signature: [u8; 32],
    integrity_signature: [u8; 32],
    iv_server_to_client: [u8; 16],
    iv_client_to_server: [u8; 16],
}

impl SessionKeys {
    /// Derives the session keys from the shared secret and both peers' public info.
    ///
    /// The HKDF salt is the 8-byte big-endian packet salt followed by a fixed
    /// 24-byte domain constant. The info strings are:
    ///
    /// * `a_to_b;a=<server>;b=<client>;protocol=<protocol>` for the server-to-client AES key,
    /// * `b_to_a;...` for the client-to-server AES key,
    /// * `authenticate;a=<server>;b=<client>` for the session-service MAC key,
    /// * `verify;a=<server>;b=<client>` for the integrity MAC key.
    ///
    /// AES keys are 16 bytes, MAC keys 32. The IVs come from a Java
    /// `Random` seeded with `Arrays.hashCode` of the integrity digest: the first
    /// 16 bytes are the server-to-client IV, the next 16 the client-to-server IV.
    pub fn derive(
        shared_secret: &[u8; 32],
        common: SessionCommonInfo,
        server: PublicPeerInfo,
        client: PublicPeerInfo,
    ) -> Result<Self, CryptoError> {
        let connection = format!(
            "a={};b={};protocol={}",
            server.name, client.name, common.protocol_version
        );
        let auth = format!("a={};b={}", server.name, client.name);

        let mut salt = Vec::with_capacity(32);
        salt.extend_from_slice(&common.salt.to_be_bytes());
        salt.extend_from_slice(&HKDF_SALT);
        let hkdf = Hkdf::<Sha256>::new(Some(&salt), shared_secret);

        let mut stream_a_to_b = [0u8; 16];
        let mut stream_b_to_a = [0u8; 16];
        let mut auth_signature = [0u8; 32];
        let mut integrity_signature = [0u8; 32];
        hkdf.expand(
            format!("a_to_b;{connection}").as_bytes(),
            &mut stream_a_to_b,
        )
        .map_err(|_| CryptoError::Key)?;
        hkdf.expand(
            format!("b_to_a;{connection}").as_bytes(),
            &mut stream_b_to_a,
        )
        .map_err(|_| CryptoError::Key)?;
        hkdf.expand(
            format!("authenticate;{auth}").as_bytes(),
            &mut auth_signature,
        )
        .map_err(|_| CryptoError::Key)?;
        hkdf.expand(
            format!("verify;{auth}").as_bytes(),
            &mut integrity_signature,
        )
        .map_err(|_| CryptoError::Key)?;

        let mut keys = Self {
            common,
            peer_a: server,
            peer_b: client,
            stream_a_to_b,
            stream_b_to_a,
            auth_signature,
            integrity_signature,
            iv_server_to_client: [0; 16],
            iv_client_to_server: [0; 16],
        };
        let digest = keys.integrity_digest();
        let mut random = JavaRandom::new(arrays_hash_code(&digest));
        random.next_bytes(&mut keys.iv_server_to_client);
        random.next_bytes(&mut keys.iv_client_to_server);
        Ok(keys)
    }

    /// The common info these keys were derived from.
    pub fn common(&self) -> SessionCommonInfo {
        self.common
    }

    /// Peer `A` (the server).
    pub fn server(&self) -> &PublicPeerInfo {
        &self.peer_a
    }

    /// Peer `B` (the client).
    pub fn client(&self) -> &PublicPeerInfo {
        &self.peer_b
    }

    /// The integrity digest sent in the serverbound `key` packet (HMAC-SHA256).
    ///
    /// It covers the common info, `+`, peer A's name and public key, `+`, peer
    /// B's name and public key, each field separated exactly as the peers
    /// describe it.
    pub fn integrity_digest(&self) -> [u8; 32] {
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&self.integrity_signature) else {
            unreachable!("HMAC accepts a 32-byte key");
        };
        self.common.update_digest(&mut mac);
        mac.update(b"+");
        self.peer_a.update_digest(&mut mac);
        mac.update(b"+");
        self.peer_b.update_digest(&mut mac);
        mac.finalize().into_bytes().into()
    }

    /// The session-service server id: the first 25 bytes of the authentication
    /// MAC, uppercase Base32 with the hex alphabet (`0-9`, `A-V`).
    pub fn authentication_digest(&self) -> String {
        let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&self.auth_signature) else {
            unreachable!("HMAC accepts a 32-byte key");
        };
        mac.update(&self.peer_a.to_der());
        mac.update(b"+");
        mac.update(&self.peer_b.to_der());
        let digest = mac.finalize().into_bytes();
        base32_hex(&digest[..25])
    }

    /// The AES-128/CFB8 cipher that decrypts what the peer sends to `own`.
    pub fn inbound_cipher(&self, own: Side) -> Cfb8 {
        match own {
            Side::Server => Cfb8::with_iv(&self.stream_b_to_a, &self.iv_client_to_server),
            Side::Client => Cfb8::with_iv(&self.stream_a_to_b, &self.iv_server_to_client),
        }
    }

    /// The AES-128/CFB8 cipher that encrypts what `own` sends to the peer.
    pub fn outbound_cipher(&self, own: Side) -> Cfb8 {
        match own {
            Side::Server => Cfb8::with_iv(&self.stream_a_to_b, &self.iv_server_to_client),
            Side::Client => Cfb8::with_iv(&self.stream_b_to_a, &self.iv_client_to_server),
        }
    }

    /// The connection cipher for `own`: outbound and inbound halves with their own keys and IVs.
    pub fn connection_cipher(&self, own: Side) -> Cfb8 {
        match own {
            Side::Server => Cfb8::from_parts(
                &self.stream_a_to_b,
                &self.iv_server_to_client,
                &self.stream_b_to_a,
                &self.iv_client_to_server,
            ),
            Side::Client => Cfb8::from_parts(
                &self.stream_b_to_a,
                &self.iv_client_to_server,
                &self.stream_a_to_b,
                &self.iv_server_to_client,
            ),
        }
    }
}

/// Java's `Arrays.hashCode(byte[])`, which seeds the IV generator.
fn arrays_hash_code(bytes: &[u8]) -> i32 {
    bytes.iter().fold(1i32, |hash, byte| {
        // Java's `byte` is signed, so each element is sign-extended to `int`.
        hash.wrapping_mul(31)
            .wrapping_add(i32::from(byte.cast_signed()))
    })
}

/// The subset of `java.util.Random` the IV generator uses.
struct JavaRandom {
    seed: u64,
}

impl JavaRandom {
    const MULTIPLIER: u64 = 0x0005_deec_e66d;
    const ADDEND: u64 = 0xb;
    const MASK: u64 = (1 << 48) - 1;

    fn new(seed: i32) -> Self {
        // `Random(long)` mixes the seed; the int is sign-extended first.
        Self {
            seed: (i64::from(seed).cast_unsigned() ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = self
            .seed
            .wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::ADDEND)
            & Self::MASK;
        let value = u32::try_from(self.seed >> (48 - bits)).unwrap_or(0);
        value.cast_signed()
    }

    fn next_bytes(&mut self, out: &mut [u8]) {
        let mut index = 0;
        while index < out.len() {
            for byte in self.next(32).to_le_bytes() {
                if index < out.len() {
                    out[index] = byte;
                    index += 1;
                }
            }
        }
    }
}

/// RFC 4648 Base32 with the extended-hex alphabet, no padding.
fn base32_hex(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("valid hex"))
            .collect()
    }

    #[test]
    fn x25519_shared_secrets_agree() {
        let alice = SessionKeyPair::from_secret([7; 32]);
        let bob = SessionKeyPair::from_secret([11; 32]);
        assert_eq!(
            alice.shared_secret(&bob.public_key()),
            bob.shared_secret(&alice.public_key())
        );
    }

    #[test]
    fn public_key_der_round_trips() {
        let pair = SessionKeyPair::from_secret([3; 32]);
        let der = pair.public_key_der();
        assert_eq!(der.len(), 44);
        assert_eq!(
            PublicPeerInfo::from_der("Alex", &der).unwrap(),
            PublicPeerInfo {
                name: "Alex".into(),
                public_key: pair.public_key()
            }
        );
        assert!(matches!(
            PublicPeerInfo::from_der("Alex", &der[..43]),
            Err(CryptoError::Key)
        ));
    }

    #[test]
    fn java_random_next_bytes_matches_the_jdk() {
        // jshell, JDK 17: Arrays.hashCode of (i*7+3) for i in 0..32 is 1686422129;
        // two nextBytes(16) calls give these values.
        let bytes: Vec<u8> = (0..32u32)
            .map(|i| u8::try_from(i * 7 + 3).expect("byte"))
            .collect();
        let seed = arrays_hash_code(&bytes);
        assert_eq!(seed, 1_686_422_129);
        let mut random = JavaRandom::new(seed);
        let mut first = [0u8; 16];
        let mut second = [0u8; 16];
        random.next_bytes(&mut first);
        random.next_bytes(&mut second);
        assert_eq!(
            first.as_slice(),
            hex("9880c703cd54d353adf0c63ce5b2295e").as_slice()
        );
        assert_eq!(
            second.as_slice(),
            hex("cec758853d008640e5dc761d8096989f").as_slice()
        );
    }

    #[test]
    fn captured_26_4_exchange_matches_the_derived_keys() {
        // Captured from Paper 26.4 build 67 with a fixed client secret of [0x42; 32].
        // Paper accepted the integrity digest and continued to the session check; the
        // stream keys and IVs were recomputed independently with OpenSSL 3.2 HKDF and
        // the JDK's Random.
        let server_der = hex(
            "302a300506032b656e032100c09c9059012968359f120ae852a42123859e005f159a2331\
             93482a82bb1c7325",
        );
        let client_der = hex(
            "302a300506032b656e032100132c442be010fbd57e72603328aa76e71fccc1503aae2193\
             27d14d9c9993f472",
        );
        let shared: [u8; 32] =
            hex("a820034936379cda7b9ba5197f471a448d3b440e436071e8ed1e3efa384fe562")
                .try_into()
                .unwrap();
        let pair = SessionKeyPair::from_secret([0x42; 32]);
        assert_eq!(pair.public_key_der(), client_der);
        let server = PublicPeerInfo::from_der("server", &server_der).unwrap();
        let client = PublicPeerInfo::from_der("Ref264Online", &client_der).unwrap();
        assert_eq!(pair.shared_secret(&server.public_key), shared);

        let keys = SessionKeys::derive(
            &shared,
            SessionCommonInfo {
                protocol_version: 778,
                salt: 6_009_520_470_611_516_363,
                authentication_requested: true,
            },
            server,
            client,
        )
        .unwrap();
        assert_eq!(
            keys.stream_a_to_b.as_slice(),
            hex("cfb6e581c6e486977f724d0a63a491f3").as_slice()
        );
        assert_eq!(
            keys.stream_b_to_a.as_slice(),
            hex("6bb98c368ee4279a988548115d915c8c").as_slice()
        );
        assert_eq!(
            keys.auth_signature.as_slice(),
            hex("0fa6111a8ae04a807427fc37140ba1f7e34a79e71a0939c696e5d24f5f2abd16").as_slice()
        );
        assert_eq!(
            keys.integrity_signature.as_slice(),
            hex("fba9f9fd0f45a08d290e3f2e4d7c49ee4456c9b6af124e3f48dfdf8848ee600d").as_slice()
        );
        assert_eq!(
            keys.integrity_digest().as_slice(),
            hex("7fc3278e4d4abd0edab6db44a35566003089848a4fae26995870391cbca431de").as_slice()
        );
        assert_eq!(
            keys.iv_server_to_client.as_slice(),
            hex("7f2db442f3297f26ae990499f608bbc7").as_slice()
        );
        assert_eq!(
            keys.iv_client_to_server.as_slice(),
            hex("b826f731faa83adb2e108e8cfe0c23d8").as_slice()
        );
        assert_eq!(
            keys.authentication_digest(),
            "9PS4FD3PG2OJ4UI4OT1VP5M117SO1GSVJEJKF0DN"
        );
    }

    #[test]
    fn the_clients_own_protocol_enters_every_derived_value() {
        // A mode that serves two releases derives with the protocol each client announced: the
        // client does the same with its own, so a 26.4 and a 26.4.1 client each get their keys.
        let derive = |protocol_version| {
            SessionKeys::derive(
                &[5; 32],
                SessionCommonInfo {
                    protocol_version,
                    salt: 11,
                    authentication_requested: true,
                },
                PublicPeerInfo {
                    name: "server".into(),
                    public_key: [1; 32],
                },
                PublicPeerInfo {
                    name: "Alex".into(),
                    public_key: [2; 32],
                },
            )
            .expect("derive")
        };
        let (old, new) = (derive(778), derive(779));
        assert_eq!(old.integrity_digest(), derive(778).integrity_digest());
        assert_ne!(old.integrity_digest(), new.integrity_digest());
        assert_ne!(old.authentication_digest(), new.authentication_digest());
        assert_ne!(old.stream_a_to_b, new.stream_a_to_b);
        assert_ne!(old.stream_b_to_a, new.stream_b_to_a);
    }

    #[test]
    fn base32_hex_uses_the_extended_hex_alphabet() {
        assert_eq!(base32_hex(b""), "");
        assert_eq!(base32_hex(b"f"), "CO");
        assert_eq!(base32_hex(b"foobar"), "CPNMUOJ1E8");
    }

    #[test]
    fn authentication_digest_is_40_uppercase_hex32_chars() {
        let keys = SessionKeys::derive(
            &[9; 32],
            SessionCommonInfo {
                protocol_version: 778,
                salt: 42,
                authentication_requested: true,
            },
            PublicPeerInfo {
                name: "server".into(),
                public_key: [1; 32],
            },
            PublicPeerInfo {
                name: "Alex".into(),
                public_key: [2; 32],
            },
        )
        .expect("derive");
        let digest = keys.authentication_digest();
        assert_eq!(digest.len(), 40);
        assert!(
            digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'V').contains(&b))
        );
    }

    #[test]
    fn integrity_digest_is_stable_and_directional_keys_differ() {
        let keys = SessionKeys::derive(
            &[5; 32],
            SessionCommonInfo {
                protocol_version: 778,
                salt: -7,
                authentication_requested: false,
            },
            PublicPeerInfo {
                name: "server".into(),
                public_key: [1; 32],
            },
            PublicPeerInfo {
                name: "Alex".into(),
                public_key: [2; 32],
            },
        )
        .expect("derive");
        assert_eq!(keys.integrity_digest(), keys.integrity_digest());
        let plain = b"client to server".to_vec();
        let mut client_out = plain.clone();
        keys.outbound_cipher(Side::Client).encrypt(&mut client_out);
        let mut server_in = client_out.clone();
        keys.inbound_cipher(Side::Server).decrypt(&mut server_in);
        assert_eq!(server_in, plain);
        let mut other = client_out;
        keys.inbound_cipher(Side::Client).decrypt(&mut other);
        assert_ne!(other, plain);
    }
}
