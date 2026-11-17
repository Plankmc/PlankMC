# Signed-chat test keys

Throwaway RSA key pairs generated once for the M5 spikes and committed here as test fixtures:

| File | Key | Use |
|---|---|---|
| `player_priv.der` / `player_pub.der` | RSA-2048, PKCS#8 / X.509 SPKI DER | signs and verifies chat messages (`SHA256withRSA`) |
| `mojang_priv.der` / `mojang_pub.der` | RSA-4096, PKCS#8 / X.509 SPKI DER | plays the services key that signs profile keys (`SHA1withRSA`) |

They exist only so `plank-app` tests can exercise real signature verification without an RSA key
generation per test. They are not used by production code and must never be used to protect
anything. `reference/m5-research/spikes/keys/` holds the original PEM files; these are their DER
forms.
