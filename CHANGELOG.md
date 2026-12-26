# Changelog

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
