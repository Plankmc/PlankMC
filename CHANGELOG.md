# Changelog

## v1.0.1

Minecraft versions: 26.3, 26.4, 26.4.1

A security release. Everyone who runs v1.0.0 should update, above all servers that people they do
not know can join. Worlds and settings stay as they are.

- A player on the server could make it stop answering with a changed client. The check of how far a
  player or a ridden vehicle moves has an upper limit now, also while the game is frozen and where
  the movement check is off.
- A command that waits for a player's name to be looked up (`/op`, `/ban`, `/whitelist` and others)
  is dropped when its sender leaves or loses their operator level meanwhile.
- A command that follows more than 256 redirects (`execute ... run execute ...`) is refused. A far
  longer one from an operator could end the server.
- RCON accepts at most 32 connections that have not logged in.
- Two log lines about refused or closed connections can no longer be filled or broken by whoever
  connects.

## v1.0.0

Minecraft versions: 26.3, 26.4, 26.4.1

The first release of Plank, a Java Edition server written from scratch in Rust and made to behave
like Paper. Automated tests compare it with a real Paper server; the differences we know of are listed
in [docs/known-differences.md](docs/known-differences.md).

- One program for 26.3 (the default) and for 26.4 with 26.4.1. An existing world decides which
  one starts, unless you choose. Clients of 26.4 and 26.4.1 join the same server.
- The Overworld, the Nether and the End with their structures, generated from the seed or read
  from Paper and vanilla worlds.
- Survival play: blocks, crafting, redstone, farming, combat, mobs, villagers and trades, raids,
  portals, the ender dragon fight, maps, advancements and scoreboards.
- Most of vanilla's commands, with command blocks and `/execute`.
- A console with an input line, RCON, and operator, whitelist and ban files in Paper's formats.
  The log says who joined, who left and why, and what could not be saved.
- Velocity and BungeeCord forwarding and the PROXY protocol, read from Paper's files when
  `plank.toml` does not name them. Changed settings of Paper's files that have no effect are
  named at the start.
- Plank never changes a world it cannot run as it is: it offers a numbered copy or refuses to
  start. When the old world lies in the server folder or in another folder that its Bukkit or
  Paper files name, it stops or asks at the console instead of making a new one in silence.

Not in this release: data packs, plugins, and most settings of Paper's configuration files.
Minecraft's own files are not part of Plank: they are downloaded from Mojang at the first start,
after you accept the EULA.
