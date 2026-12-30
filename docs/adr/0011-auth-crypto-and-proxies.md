# ADR 0011: Authentication crypto, advisories and proxies

- Status: Accepted (2026-11-15)

## Context

M5 adds Minecraft online mode, Velocity/BungeeCord forwarding and signed chat. That needs RSA
key pairs and PKCS#1 v1.5 decryption for the login exchange, AES-128/CFB8 for the connection
cipher, SHA-1/SHA-256 signatures for sessions and profile keys, HMAC-SHA256 for Velocity, and
an HTTPS client for Mojang session services.

Three choices need a durable record: which crypto stack and versions to use, where the sans-IO
crypto lives, and how to handle `rsa`'s known timing advisory and the licenses that the new
dependency graph brings.

## Decision

### Crypto stack and location (design D2)

The stable RustCrypto line on **digest 0.10** is used in a new sans-IO module,
`plank-protocol::crypto`. It owns wire-format crypto only: RSA key generation and decryption,
the CFB8 connection cipher, the server hash, random bytes, and SHA-1/SHA-256 verification and
test-only signing. It performs no I/O, spawns no threads and does not depend on tokio.

Resolved versions at this decision:

| Crate | Version | Role |
|---|---|---|
| `rsa` | 0.9.10 | RSA-1024 keygen, PKCS#1 v1.5 decrypt, sign/verify; features `sha1`, `sha2`, `getrandom` |
| `aes` | 0.9.4 | AES-128 block cipher (cipher 0.5 line) |
| `cfb8` | 0.9.1 | Stateful CFB8, required so cipher state survives arbitrary TCP reads |
| `sha1` | 0.10.7 | Server hash and Mojang profile-key signatures; `oid` feature |
| `sha2` | 0.10.9 | SHA-256 chat signatures; workspace downgrade from 0.11 |
| `hmac` | 0.12.1 | Velocity HMAC-SHA256 |
| `getrandom` | 0.4.3 | Challenge and secret bytes via `getrandom::fill` |
| `subtle` | 2.6.1 | Constant-time challenge comparison |
| `ureq` | 3.5.2 | Blocking HTTPS client for the auth adapter |
| `toml` | 1.1.8+spec-1.1.0 | `plank.toml` parsing |
| `ring` / `rustls` / `webpki-roots` | 0.17.14 / 0.23.46 / 1.0.12 | TLS provider, protocol and root store for `ureq` |

`rsa` pulls `getrandom` 0.2.17 and digest 0.10.7; `md-5` (through `plank-types`) keeps digest
0.11.x. Both duplicate versions are expected and only warn under `multiple-versions = "warn"`.
`aes 0.9` and `cfb8 0.9` both use cipher 0.5; the `aes 0.8 + cfb8 0.10` pairing is invalid
(cfb8 0.10 does not exist).

RNG rule: `getrandom` is a byte source, not a `rand_core` RNG. RSA key generation uses
`rsa::rand_core::OsRng`; challenges and secrets use `getrandom::fill`. Mixing the two would
either not compile or silently use a different RNG line.

The crypto API is fallible where the underlying primitive can fail:
`ServerKey::generate`, `random_bytes`, `sign_sha1` and `sign_sha256` return a typed
`CryptoError` result. No `unwrap`/`expect` is used for OS RNG, key generation or signing
failure; startup maps a keygen failure to a startup error and a challenge-RNG failure to a
login/protocol error.

### HTTP client and port shape (design D4)

`plank-auth` is an adapter. It owns one synchronous `ureq::Agent` with `timeout_per_call` 5 s,
`timeout_per_read` 5 s, `timeout_global` 10 s and `http_status_as_error(false)`, so 204 and
4xx responses can be mapped rather than collapsed into one transport error. It serves discovery,
`hasJoined` and `/publickeys`. The `Authenticator`, `ProfileKeyAuthority` and `ProxyForwarding`
ports stay synchronous; `plank-net` calls them inside `spawn_blocking` with a 32-permit
semaphore and the login deadline, and holds the permit until the blocking call really returns.

`ureq` keeps both the `rustls` and `gzip` features: without `gzip`, a real CDN or Mojang
response carrying `Content-Encoding: gzip` would not be decompressed. `plank-auth` does not use
tokio and therefore needs no `deny.toml` tokio wrapper.

### Advisory RUSTSEC-2023-0071

`rsa` 0.9.10 is affected by RUSTSEC-2023-0071: its PKCS#1 v1.5 decryption is not constant time,
so timing information about the private key is observable (Marvin attack). The advisory's fix
line is 0.10, and **`rsa 0.10.0` is a published stable release (2026-11-08)**. M5 nevertheless
keeps the spike-validated 0.9.10 stack because adopting 0.10 is a crypto-line migration, not a
version bump: it moves the workspace to digest 0.11, `sha2 0.11`, `hmac 0.13`, `pkcs8 0.11` and
`signature 3`, and rewrites the `plank-protocol::crypto` API and its test vectors. Upstream's
0.10.0 documentation still warns that PKCS#1 v1.5 is vulnerable to the 2023 Marvin attack;
implicit rejection is a strong mitigation, not a proof that the residual risk is gone. M5
accepts the 0.9.10 risk with a named `deny.toml` exception and schedules the 0.10 migration as a
separate change, to be evaluated on its own evidence. The exception must be removed when the
crypto stack moves to 0.10; neither the exception nor the migration is a claim of absolute
security.

Why the exposure is bounded:

- The protocol fixes RSA-1024, which is already below current side-channel margins; the
  ciphertexts are the 16-byte AES secret and the login challenge.
- The server performs **two** decryptions per connection, both of the client's one `key`
  packet, with a **per-start** key pair, never reusing a key across starts.
- The client cannot choose the plaintext; only the ciphertexts are attacker-controlled. A padding
  oracle is therefore limited to connect/disconnect timing, and a failed decrypt closes the
  connection before any authenticated data is exposed.
- There is exactly one `key` packet per connection, no retry on the same connection, a 30 s
  login deadline, bounded concurrent logins (32), and no log of secrets, ciphertexts or keys.
- A successful attack would require a local or same-host timing observer over many handshakes
  and would still not reveal the secret without the private key. The key is per start, and the
  server never signs with it.

Residual risk is real: a local or same-host timing observer who can drive many handshakes could
learn information about a decryption and, in the worst case, recover the per-start RSA-1024
private key. That would expose the 16-byte secrets of the connections handled by that key pair
during its lifetime; it would not expose a persistent key, because a new key pair is generated
every start and the server never signs with it. The protocol itself fixes RSA-1024, which is
weaker than current recommendations independently of the timing issue. This is a bounded,
documented acceptance, not "no risk".

### Licenses

`rsa`, `aes`, `cfb8`, `hmac`, `sha1`, `sha2`, `ureq`, `rustls` and `ring` are permissive
(MIT/Apache-2.0/ISC); they are GPLv3-compatible. `webpki-roots` is **CDLA-Permissive-2.0**, a
permissive data license for the bundled Mozilla root store, not a code license. It is added to
`deny.toml`'s allow list deliberately and with a comment. The alternative (the platform
certificate verifier) was rejected because it adds dependencies and platform-specific behaviour.
`openssl-sys` stays banned.

### Secrets and logging (design D17)

`ServerKey`, `VelocityConfig`, `VelocitySettings` and `ProxySettings` get a manual redacted
`Debug`; `Cfb8` and `ServerKey` are neither `Clone` nor `Debug`. No shared secret, RSA private
key, ciphertext, `login::Key`, `CustomQueryAnswer`, `ChatSessionUpdate`, full BungeeCord host or
full profile properties are logged. Auth and forwarding errors carry static descriptions, not
payloads. Test-only signing helpers return errors and are never reachable with a production key;
test output never prints key material.

## Consequences

- `plank-protocol` gains crypto dependencies but stays sans-IO and tokio-free.
- `plank-config` carries the `toml`/`serde` parser; `plank-auth` receives plain settings types and
  never depends on `plank-config` or `plank-app`.
- `plank-server` depends on `plank-auth`, the only place that wires the concrete auth adapter.
- The lockfile carries digest 0.10 + 0.11 and getrandom 0.2 + 0.4 until upstream converges.
- Every `cargo deny check` run must show the named advisory exception; a new or changed `rsa`
  advisory is not covered by it.
- Moving to `rsa` 0.10 later is a deliberate migration: revisit the API, vectors, the advisory
  exception and this ADR.
