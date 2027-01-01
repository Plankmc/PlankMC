# Changelog

## v1.0.2

Minecraft versions: 26.3, 26.4, 26.4.1

Repairs, Paper's four unsupported settings, and less CPU for chunk generation, mobs, explosions and
entity tracking. It is also a security release: everyone who runs v1.0.0 or v1.0.1 should update,
above all servers that people they do not know can join. Worlds and settings stay as they are.

- A connection holds only a limited amount of memory before it joins the game, and the item data a
  client sends has limits on its size.
- Chunk generation, mobs, primed TNT and the tracking of entities by players use less CPU.
- An allay with an item in its hand flies to matching items again.
- Iron golems appear where the block at their feet holds water, as on many iron farms.
- A named creature shows its name at once when it comes out of a bucket, converts, splits (slimes)
  or comes out of a copper golem statue.
- A named sulfur cube keeps its name in a bucket.
- Evokers and illusioners take part in patrols and raids like the other illagers: they walk to the
  raid and through the village, pick up the leader's banner and celebrate.
- The warden's sonic boom can be seen, and the warden has its own hurt and death sounds.
- Tab completion offers the structures for `/locate structure` and `/place structure`, and the
  structure tags for `/locate structure`.
- A login refused because of the client's version is written to the log with its protocol number.
- A 26.3 server no longer warns at start about the climate of a biome only 26.4 has.
- A player standing on a happy ghast that waits in the air, or on a boat that hangs in the air,
  is no longer kicked for flying. Mobs and items stand on a waiting happy ghast too.
- A player sitting in a slow or standing minecart sets it rolling with the movement keys.
- Paper's `unsupported-settings` `allow-piston-duplication`,
  `allow-unsafe-end-portal-teleportation`, `allow-headless-pistons` and
  `allow-permanent-block-break-exploits` work, with Paper's names, meaning and defaults (off).
- `plank.toml` has a `[technical]` section: `mode = true` opens those four together, and each
  can be set on its own. Off by default.
- A falling block that touches an end portal and reaches the ground in the same tick travels
  through it instead of breaking.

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
