# Security policy

## Supported versions

Security fixes go into the latest PlankMC release only. If you run an older release, upgrade
before reporting, and check whether the problem is still there.

## Reporting a vulnerability

Please do not open a public issue for a security problem. Report it privately, in either way:

- through GitHub's private vulnerability reporting ("Report a vulnerability" in the
  repository's **Security** tab), or
- by e-mail to [security@plankmc.com](mailto:security@plankmc.com).

A useful report includes:

- the PlankMC version (or commit) and the Minecraft version it was started for (26.3, 26.4 or 26.4.1);
- the operating system and any relevant settings (`online-mode`, proxy forwarding, RCON);
- what an attacker can do and what access they need (an unauthenticated connection, a logged-in
  player, an operator, local access);
- the steps or a minimal client or packet sequence that reproduces it;
- whether the problem is already public or known to others.

## Login key exchange

In online mode on Minecraft 26.3, the protocol fixes an RSA-1024 PKCS#1 v1.5 decryption
(the same exchange vanilla and Paper use). Plank generates a fresh key pair at every
start and decrypts two values per connection, the 16-byte secret and the login challenge. The 26.4 online login uses the
X25519-based session exchange instead and does not use this path.

The `rsa` crate version Plank uses (0.9.10) has a published timing advisory,
RUSTSEC-2023-0071: its padding check is not constant-time, so response timing can carry
information about the private key. `cargo deny` allows it as a named
exception in `deny.toml`, and `docs/adr/0011-auth-crypto-and-proxies.md` records the
reasoning — including why the exposure stays narrow here (two decryptions per connection
under a key that lives for a single server start, with the client supplying only
ciphertext) and that moving to `rsa` 0.10 is planned as a separate change.

`deny.toml` has one more exception, RUSTSEC-2026-0620 for `curve25519-dalek` 4.1.3, which the 26.4
login uses. The fault is in a part that only a nightly compiler builds, while Plank pins a stable
one, and the advisory names the one operation Plank uses as unaffected.

## What to expect

Our goal is to acknowledge a report within 7 days and to agree on a fix and a disclosure date
with you after that. This is a goal, not a promise: PlankMC is maintained by volunteers. We will
credit you in the release notes unless you ask us not to.
