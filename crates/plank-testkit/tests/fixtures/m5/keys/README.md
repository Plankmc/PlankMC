# Signed-chat player key fixtures

Throwaway RSA-2048 key pair generated once for the M5 spikes and copied here from the W1-C
fixture set (commit `bd40086`, `crates/plank-app/tests/fixtures/m5/keys/`), byte-identical by Git
blob hash:

| File | Git blob | Use |
|---|---|---|
| `player_priv.der` | `6048a69526bbd08a2fbcb47859a932014f7cf501` | PKCS#8 DER, signs chat payloads in test clients |
| `player_pub.der` | `b921e319dc9d22db528ad5c689a8679c41832b81` | X.509 SPKI DER, verifies those signatures |

They are test-only and protect nothing. `plank_testkit::client::ChatSigner` includes them; no
production path or crate dependency uses them. Do not copy production or Mojang keys here.
