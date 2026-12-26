# Packet codec oracle

Proves that every clientbound packet Plank sends decodes exactly as the real client of its
version decodes it, by running the official server jar's own protocol codecs over recorded frames.

This is the one check that is not symmetric: Plank's round-trip tests encode and decode with
the same code, so they cannot see a field that both sides get wrong. The oracle decodes
Plank's bytes with vanilla's codecs and re-encodes them, so a missing presence byte, a wrong
field order or a wrong enum id shows up as a decode error, leftover bytes or a re-encode
difference. (It found that `set_objective` wrote a presence byte before the display name and
render type, and nothing after a remove.)

## The check for both versions

```sh
cargo xtask packet-check                    # 26.3 and 26.4; --version 26.3 or 26.4 for one
```

For each version it writes the packet corpus, builds the server with the packet tap, plays real
sessions against it (`packet-session`: join, movement, a fight, an explosion, containers,
commands, a trip to the nether, death) and reads every packet with that version's official codec.
The server is the real binary in its own process, so it has only what the product installs; the
test kit, which installs hooks of its own, is in the client's process.

It prints the frames per packet and ends with an error when a packet

* does not decode or leaves bytes over,
* names another registry entry than Plank meant (corpus packets that state a name),
* re-encodes differently (the order of map entries is ignored and counted as `reordered`),
* was dropped by the server because it could not be translated (`DROPPED`),

or when a session does not get through, does not receive a packet of its `REQUIRED` list, or the
official codec did not read in it each of the stacks with components of `SESSION_STACKS` (worn,
lying on the ground, traded, in a container, as an advancement icon). Packets
about entries that 26.3 does not have are counted apart.

A `level_chunk_with_light` carries its sections as an opaque byte array, so the check also
unpacks every section with that version's own `LevelChunkSection`: block states, and biomes
(64 cells of 4x4x4 in 26.3, one per block, 4096, in 26.4). Every palette value is resolved, so
an id the registry does not have fails, and so does any byte left over after the dimension's
section count (read from the login or respawn packet; the section count of another connection's
dimension is accepted because one tap file holds every connection of the version). A `chunks_biomes` payload is
read the same way, as biomes only. Before the frames, a self-test writes a section with the
official writer, reads it back and requires that one extra byte, a truncation, an unknown block
state and an unknown biome are rejected, so a reader that stopped checking fails the run. Before each version a control
(`dropped-packet`) lets the real connection writer drop one packet; the check fails unless its search
of the log finds exactly that one, so it cannot miss dropped packets in silence. Files go to `target/packet-check/<version>`:
`report/report.jsonl`, `report/problems.txt` (every bad frame), `report/nested.tsv` (how often each
nested type was read; 0 is a gap of the check) and `server.log`.

What it does not prove: packets that no session or corpus case sends (`never` in its output), ids
that Plank does not name in the corpus (songs and block states in `level_event` are named), and
when a server sends a packet. [`v26_4/PacketOracle.java`](v26_4/PacketOracle.java) is the program behind it; for
26.3 its parts marked `26.4 only` are left out.

The other direction: the official codec writes every serverbound packet with every enum value,
and Plank reads them. The second command also compares the default components of every item.

```sh
cargo xtask packet-oracle --serverbound --version 26.4
cargo run -p plank-testkit --example packet-serverbound
cargo xtask packet-oracle --serverbound --version 26.3 --out target/packet-oracle-26.3/report.jsonl
cargo run -p plank-testkit --example packet-serverbound -- 26.3
```

## Running the oracle by hand

For each version, one after the other. The tap keeps the families apart under
`target/packet-tap/<version family>`, and the oracle without `--frames` reads the folder of
its `--version`:

```sh
# The generated corpus (nested types with variants and optionals).
cargo run -p plank-testkit --example packet-corpus --features packet-tap -- 26.3

# Optional: record what the end-to-end suites actually send.
cargo nextest run -p plank-testkit --test inprocess --features plank-testkit/packet-tap

# Decode everything the tap wrote for this version with the vanilla codecs.
cargo xtask packet-oracle --reencode --version 26.3

cargo run -p plank-testkit --example packet-corpus --features packet-tap -- 26.4
cargo xtask packet-oracle --reencode --version 26.4
```

`cargo xtask packet-oracle --version 26.3` downloads the 26.3 server jar from Mojang's manifest
(SHA-1 verified), extracts the inner jar and the bundled libraries into the xtask cache, and runs
[`PacketOracle.java`](PacketOracle.java) in an `eclipse-temurin:25-jdk` container. Frames are
read from `target/packet-tap/26.3`, the folder of `--version` (or `--frames <dir>`), the report
is written to `target/packet-oracle/report.jsonl`, and the command prints a table per packet id
plus the coverage of `data/26.3/packets.json`'s clientbound ids. `--strict` fails on a decode
error.

This needs Docker. It also needs network access to Mojang's manifest for the jar download.
Run it directly, one version after the other:

```sh
cargo xtask packet-oracle --reencode --version 26.3
cargo xtask packet-oracle --reencode --version 26.4
```

The same commands work on any machine with Docker.

## Frames

The tap (`plank-net`, feature `packet-tap`, `$PLANK_PACKET_TAP`, default `target/packet-tap`)
writes one `tap-<pid>.frames` per process and version family, under `<family>/` (`26.3` or
`26.4`; the `26.4` folder also holds 26.4.1 clients, whose clientbound bytes are written the
same — only the serverbound `set_game_rule` form differs between protocols 778 and 779),
before compression and encryption:

* 4 bytes `PKTF`, one version byte (`1`);
* per record: one state byte (`0` login, `1` configuration, `2` play, `3` status), a big-endian `u32`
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
