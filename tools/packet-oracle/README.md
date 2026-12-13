# Packet codec oracle

Proves that every clientbound packet Plank sends decodes exactly as the real 26.3 client
decodes it, by running the official server jar's own protocol codecs over recorded frames.

This is the one check that is not symmetric: Plank's round-trip tests encode and decode with
the same code, so they cannot see a field that both sides get wrong. The oracle decodes
Plank's bytes with vanilla's codecs and re-encodes them, so a missing presence byte, a wrong
field order or a wrong enum id shows up as a decode error, leftover bytes or a re-encode
difference. (It found that `set_objective` wrote a presence byte before the display name and
render type, and nothing after a remove.)

## Running

```sh
# The generated corpus (nested types with variants and optionals).
cargo run -p plank-testkit --example packet-corpus --features packet-tap

# Optional: record what the end-to-end suites actually send.
cargo nextest run -p plank-testkit --test inprocess --features plank-testkit/packet-tap

# Decode everything the tap wrote with the vanilla codecs.
cargo xtask packet-oracle --reencode
```

`cargo xtask packet-oracle` downloads the 26.3 server jar from Mojang's manifest (SHA-1
verified), extracts the inner jar and the bundled libraries into the xtask cache, and runs
[`PacketOracle.java`](PacketOracle.java) in an `eclipse-temurin:25-jdk` container. Frames are
read from `target/packet-tap` (or `--frames <dir>`), the report is written to
`target/packet-oracle/report.jsonl`, and the command prints a table per packet id plus the
coverage of `data/26.3/packets.json`'s clientbound ids. `--strict` fails on a decode error.

Docker and network access to Mojang's manifest are needed. The oracle never runs on a
developer PC in this repository's workflow: `PROFILE=standard-x86-docker
run-remote.sh <worktree> run -p xtask -- packet-oracle --reencode` runs it on the remote
sandbox.

## Frames

The tap (`plank-net`, feature `packet-tap`, `$PLANK_PACKET_TAP`, default `target/packet-tap`)
writes one `tap-<pid>.frames` per process, before compression and encryption:

* 4 bytes `PKTF`, one version byte (`1`);
* per record: one state byte (`0` login, `1` configuration, `2` play), a big-endian `u32`
  length, then the packet (`VarInt` id followed by the body).

A frame is a whole packet as the client's decoder sees it, so the oracle feeds it to the
state's clientbound `ProtocolInfo` codec unchanged.

## Reading the report

| Field | Meaning |
|---|---|
| `count` | frames of this id |
| `errors` | frames the client would reject |
| `trailing` | frames that decode but leave bytes (the client also rejects them) |
| `warnings` | re-encode differs: usually non-canonical, not a bug |

Re-encode differences are warnings because some fields are written non-canonically by either
side: maps are hash-ordered, and vanilla drops flag bits it does not know when re-encoding.
The report gives the first differing byte offset and a few bytes of context.

## Limits

* The oracle builds a client registry access from the vanilla pack, not from Plank's
  `registry_data`. A packet whose registry id is valid only in Plank's registry order can
  therefore be reported as an error (or decode to a different entry). Registry ids in the
  report's `registry_ids.txt` dump settle the hard-coded ordinals.
* A frame that decodes to a different value of the same shape (for example a swapped enum
  with the same width) is only visible through the re-encode warning, and only when vanilla
  normalises it. The coverage table is what tells you which ids were never exercised at all.
