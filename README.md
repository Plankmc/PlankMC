<p align="center">
  <a href="https://plankmc.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
      <img src="docs/assets/banner-light.svg" alt="PlankMC: a machine that presses sheets of paper into planks" width="100%">
    </picture>
  </a>
</p>

<h3 align="center">Turning Paper into Planks.</h3>

<p align="center">
  A Minecraft: Java Edition server written from scratch in Rust<br>
  and made to behave like <a href="https://papermc.io">Paper</a>. Unmodified clients just join.
</p>

<p align="center">
  <a href="https://github.com/Plankmc/PlankMC/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Plankmc/PlankMC?style=flat-square&color=c2542f&label=release"></a>
  <img alt="Minecraft 26.3, 26.4 and 26.4.1" src="https://img.shields.io/badge/minecraft-26.3%20%7C%2026.4%20%7C%2026.4.1-4b8b3b?style=flat-square">
  <img alt="Linux and Windows" src="https://img.shields.io/badge/runs%20on-Linux%20%7C%20Windows-292949?style=flat-square">
  <a href="LICENSE"><img alt="License: GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-7574b5?style=flat-square"></a>
</p>

<p align="center">
  <a href="#quick-start"><b>Quick start</b></a> ·
  <a href="docs/moving-from-paper.md"><b>Moving from Paper</b></a> ·
  <a href="docs/known-differences.md"><b>Known differences</b></a> ·
  <a href="docs/roadmap.md"><b>Roadmap</b></a> ·
  <a href="https://plankmc.com"><b>plankmc.com</b></a>
</p>

---

## Why Plank

<table>
  <tr>
    <td width="50%" valign="top"><b>🪵 The full survival game</b><br>Mobs, combat, redstone, farming, villages and trades, raids, the Nether, the End and the dragon.</td>
    <td width="50%" valign="top"><b>📄 Behaves like Paper</b><br>The same scripted client plays on a real Paper server and on Plank, and the results are compared. What differs is <a href="docs/known-differences.md">written down</a>.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>🌍 Opens your worlds</b><br>Reads and saves Paper and vanilla worlds of the supported versions. A world that has to change is copied first; the original stays as it is.</td>
    <td width="50%" valign="top"><b>🔀 Two modes, one program</b><br>26.3, or 26.4 and 26.4.1 together on one server. The world decides, unless you choose.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>🛡️ At home behind a proxy</b><br>Velocity and BungeeCord forwarding and the PROXY protocol, read from Paper's own files.</td>
    <td width="50%" valign="top"><b>🪶 Light</b><br>One program. No Java, no garbage collector.</td>
  </tr>
</table>

## How it compares

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/benchmark-dark.svg">
    <img src="docs/assets/benchmark-light.svg" alt="2,200 mobs on 2 CPUs. Memory: Plank 451 MiB, Paper 2.3 GiB. Slowest ticks: Plank 45.6 ms, Paper 70.4 ms. CPU time for each tick: Plank 43.4 ms, Paper 68.5 ms." width="100%">
  </picture>
</p>

**Where Paper is ahead:** with 4 CPUs its average tick was 5 % faster in this test, and with 50 idle
players it was faster on 2 and on 4 CPUs (5.6 to 6.3 ms against 7.8 to 8.2 ms).

<sub>Medians of three runs on 13 December 2026, before the release. Paper ran with a 2 GiB heap, and most of its
memory is heap that Java keeps. Code added since then costs Plank some CPU, most of all network work
in 26.3 mode. The method, every number and the later measurements are in
<a href="docs/benchmarks.md">docs/benchmarks.md</a>.</sub>

## Quick start

> [!IMPORTANT]
> Make a backup before you open an existing world or server folder with Plank.

**1. Download** the archive for your system from the
[latest release](https://github.com/Plankmc/PlankMC/releases/latest) and unpack it where the server
should live.

**2. Start it** from a terminal in that folder:

```sh
./plank          # Linux
.\plank.exe      # Windows
```

**3. Join** `localhost:25565` with a client of version 26.3. For a new world of the newer version, start
it with `--game-version 26.4.1`.

To stop, type `stop` and wait until the program ends.

### First start

Plank asks you to accept the [Minecraft EULA](https://www.minecraft.net/eula): type `true`, or start it
with `--eula true` where there is no console. It then downloads the official server jar from Mojang
into `cache/` and reads from it what it may not redistribute, such as recipes, loot tables and
structures. In 26.3 mode it needs two of them, about 60 MB each.

All options, proxies, worlds and settings are described in [running a server](docs/running.md).

## Coming from Paper

Point Plank at a copy of your server folder. It uses the worlds, player data, operators, whitelist and
bans that are there, and Paper's proxy settings. It names the changed settings it does not apply when
it starts. [Moving a Paper server to Plank](docs/moving-from-paper.md) goes through it step by step,
and through the way back.

## What is not there yet

| | In v1.0.0 |
|---|---|
| **Data packs** | No, planned for v1.1. A world that uses them is not opened as it is. |
| **Plugins** | No, planned for later. Bukkit, Spigot and Paper plugins do not run. |
| **Paper's configuration** | Most settings run at Paper's defaults. The proxy settings are read. |
| **Fabric and Forge mods** | No, and not a goal. |
| **Bedrock players** | Not built in; they can join through [Geyser](https://geysermc.org). |

See the [roadmap](docs/roadmap.md) for what comes next.

## Build it yourself

You need Rust (rustup installs the pinned version) and a C compiler; on Windows, the Visual Studio
Build Tools.

```sh
git clone https://github.com/Plankmc/PlankMC.git
cd PlankMC
cargo build --release -p plank-server
```

The program is `target/release/plank`. [Building and developing](docs/development.md) has the tests and
the tools, and [architecture](docs/architecture.md) shows how the code is laid out.

## Help and contributing

- **Found a bug?** Open an [issue](https://github.com/Plankmc/PlankMC/issues) with the version, the steps
  and what Paper does instead. Look in [known differences](docs/known-differences.md) first.
- **Found a security problem?** Report it in private, as [SECURITY.md](SECURITY.md) says. Please do not
  open an issue.
- **Want to write code?** Start with [CONTRIBUTING.md](CONTRIBUTING.md). The clean-room rules come first:
  no decompiled Minecraft code, ever.

## License

Copyright (C) 2026 PlankMC contributors

PlankMC is free software: you can redistribute it and/or modify it under the terms of the
[GNU General Public License v3.0](LICENSE) as published by the Free Software Foundation. It is
distributed WITHOUT ANY WARRANTY; see the license for details. Ported third-party code keeps its own
notices; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

PlankMC is not an official Minecraft product and is not approved by or associated with Mojang or
Microsoft. It contains no Minecraft game code or assets. `data/<version>/` holds facts such as ids,
numbers and block shapes, extracted with Mojang's own data generator and a probe. It does include a
Rust port of Brigadier, Mojang's command library, which Mojang publishes under the MIT license. The
official Minecraft server jars are downloaded from Mojang at the [first start](#first-start) and are not
redistributed. You need your own copy of Minecraft to play.
