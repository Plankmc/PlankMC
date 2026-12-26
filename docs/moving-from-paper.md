# Moving a Paper server to Plank

Plank reads an existing server folder: `server.properties`, the world, `eula.txt`, the operator,
whitelist and ban lists. Of Paper's, Spigot's and Bukkit's own configuration files it applies
the proxy settings and the world container; the rest is reported at start. Plank never writes
Paper's, Spigot's and Bukkit's own files, and never creates a `plank.toml`.

The world must be one of 26.3, 26.4 or 26.4.1. Open an older one once with Paper of one of these
versions first. Without a chosen version Plank runs the version of your world: a 26.4 or 26.4.1
world starts as 26.4.1, a 26.3 world or no world as 26.3. To choose it, use `--game-version` or
`game-version` in the `[world]` table of `plank.toml`.

The `plugins/` folder is not loaded: nothing in it runs, and its protections are gone from the
first start (claims, permissions, login checks and anti-cheat plugins included). Jars left in it
are ignored.

Back up the folder before the first start, and keep the server port firewalled so that only your
proxy can reach it, as with Paper.

## Proxy settings

A server that was behind Velocity or BungeeCord stays behind it without any change. These keys
are read:

| File | Keys | Used for |
|---|---|---|
| `config/paper-global.yml` | `proxies.velocity.enabled`, `.online-mode`, `.secret` | Velocity modern forwarding |
| `config/paper-global.yml` | `proxies.bungee-cord.online-mode` | BungeeCord forwarding |
| `config/paper-global.yml` | `proxies.bungee-cord.enabled` | BungeeCord forwarding (26.4) |
| `config/paper-global.yml` | `proxies.proxy-protocol` | HAProxy PROXY protocol |
| `spigot.yml` | `settings.bungeecord` | BungeeCord forwarding (26.3, and 26.4 before the file is converted) |
| `paper.yml` | the older spellings of the keys above | very old servers |

For each key, the first of these that states it wins:

1. `plank.toml` (an empty `secret` there counts as not written),
2. the Paper files,
3. the default: PROXY protocol and both forwardings off, and `online-mode` on for each
   forwarding.

`PAPER_VELOCITY_SECRET`, when set and not empty, replaces the secret from any file, as on Paper.
As on Paper, Velocity without a secret is switched off, with an error in the log.

The log has one line naming the files the settings came from and what they switch on, and one
warning naming the keys on which `plank.toml` and a Paper file disagree. The secret is never
logged or copied.

The release the server runs (`[world] game-version` or `--game-version`) decides the rules:

- **26.3** reads BungeeCord's switch from `spigot.yml`, where only an unquoted `true` (or `yes`,
  `on`) switches it on. Velocity and BungeeCord can both be on, and then a login has to satisfy
  both.
- **26.4** keeps the switch in `config/paper-global.yml` as `proxies.bungee-cord.enabled`. A
  folder that Paper 26.4 has not converted yet (`_version` below 32) still has it in
  `spigot.yml`; a value already in `paper-global.yml` wins. As Paper does in that conversion, a
  `spigot.yml` without a `config-version` of 4 or more counts as off, with a warning. When both
  forwardings are on, only Velocity is used.

### When the start stops

Plank does not guess who may connect. The server does not start when one of these files exists
and cannot be read or understood: broken YAML, more than one document, a value of the wrong
type, a single value where a section belongs, a link to nothing, more than 1 MiB. The message
names the file and the line or key. Correct the file, or move it out of the folder and write the
settings in `plank.toml`.

Two more cases stop the start: on 26.3, a `paper.yml` next to a `config/paper-global.yml` with
different proxy settings (Paper would overwrite the second with the first); and a secret written
without quotes that YAML would change: a date, a decimal number, or a number with leading
zeros such as 0012.

The world is never replaced by a new one in silence. When the world container named in these
files does not exist (Paper creates it), or there is no world in the chosen folder but one in
another folder this server names, the message gives the folders and what to do. At a console you
can then type `create` to make a new world in the chosen folder; `--missing-world create` says
the same without a console. Otherwise the start stops. The existing world is not touched.

A ban list that cannot be read, or `whitelist.json` while the whitelist is on, also stops the
start before anything is changed. At a console you can type `continue` to run with an empty
list: the file is not changed, the commands that would write it are refused, its bans do not
work, and with the whitelist on only operators can join.

## Settings that are not applied

At start, one warning lists every setting in these files whose value differs both from Paper's
default and from what Plank does, with the file, the key and the effect:

- `config/paper-global.yml`, `config/paper-world-defaults.yml` and each `paper-world.yml`,
- `spigot.yml`, `bukkit.yml` (on 26.4, only while they are not converted) and `permissions.yml`.

Every key that Paper 26.3 and 26.4 write in these files is compared, with the entries you add to
its open sections (structure and feature seeds, packet limiter overrides, attribute overrides,
world generators and the like). A key Paper does not write is not looked at for this warning, and
of the old `paper.yml` only the proxy settings are read.

The warning also names the keys of `server.properties` that have no effect, when they are switched
on or changed from their default. It reports the files that Plank does not apply at all as well:
`commands.yml` (its aliases, command-block overrides and vanilla-permissions switch), `help.yml`
(its help topics) and the rest of the old `paper.yml` beyond the proxy keys above; no entry of
`permissions.yml` is applied either.

`settings.world-container` in `bukkit.yml` (on 26.4, `misc.world-container` in
`config/paper-global.yml`) is followed when the command line names no world container:
`level-name` is taken relative to it, and `--world-dir` and its spellings win when given.

**Custom seeds and generators matter for the world.** Chunks that already exist stay as they
are, but Plank generates new chunks with the vanilla seeds, so structures and features there
will not be where Paper would have put them.

Some settings have a counterpart that you can set:

| Paper, Spigot or Bukkit setting | Plank |
|---|---|
| `misc.enable-nether` | `allow-nether` in `server.properties` |
| `settings.allow-end`, `misc.enable-end` | `[levels] allow-end` in `plank.toml` |
| `settings.connection-throttle`, `misc.connection-throttle` | `[network] connection-throttle` (off behind a proxy) |
| `environment.nether-ceiling-void-damage-height`, zombified piglin portal spawns | `[portals]` |
| `command-blocks.permissions-level` | `[command-blocks] permissions-level` |
| portal search and creation radius, `disable-end-credits`, nerfed portal piglins | `[portals]` |
| `environment.max-block-ticks`, `max-fluid-ticks` | `[ticks]` |

The other differences from Paper are listed in [known-differences.md](known-differences.md).
