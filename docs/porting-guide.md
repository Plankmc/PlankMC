# Porting guide

How to bring a vanilla/Paper behaviour into Plank.

## 1. Set up the references (once)

```sh
cargo xtask decompile     # reference/vanilla-src: decompiled vanilla 26.3 (Vineflower, in Docker)
cargo xtask paper-ref     # reference/paper: Paper's repository (patches under paper-server/patches)
docker compose -f docker/paper/compose.yml up -d --wait   # Paper 26.3 to compare against
```

`reference/` is git-ignored. Never copy code out of it (see CONTRIBUTING.md).

## 2. Understand the behaviour

1. Find the vanilla class (names are Mojang's own since 26.1, e.g.
   `net.minecraft.server.network.ServerGamePacketListenerImpl`).
2. Check whether Paper changes it: look for
   `reference/paper/paper-server/patches/sources/<same path>.java.patch` and for Paper's own
   features under `paper-server/src`.
3. Write down the observable behaviour (packets, order, timings, edge cases) before writing code.

## 3. Capture what Paper actually does

Extend `plank_testkit::client` or the differential suite so the behaviour is observable from a
client, then run it against Paper. Paper's output is the specification; the source explains it.

## 4. Implement in the right layer

| Behaviour | Layer |
|---|---|
| A new packet or wire type | `plank-protocol` |
| Data the vanilla data generator can export | `xtask extract-data` + `xtask codegen` → `plank-data` |
| World model or block rules | `plank-world` (later `plank-game`) |
| Disk formats (region files, chunk NBT, `level.dat`, player files) | `plank-anvil` |
| Game logic run every tick, reactions to packets | `plank-app` |
| Anything that talks to the OS, network, disk or other services | an adapter behind a port |

## 5. Prove it

- Unit tests for the logic, with oracle values from Java or vanilla data when parity matters.
- A differential check comparing Plank and Paper.
- Add a row to [`porting-map.md`](porting-map.md) and, if Plank intentionally differs, to
  [`known-differences.md`](known-differences.md).
