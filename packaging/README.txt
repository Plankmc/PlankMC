Plank {version}
===============

Plank is a Minecraft: Java Edition server written in Rust that behaves like Paper.
It is not an official Minecraft product and is not approved by or associated with
Mojang or Microsoft.

This program runs on: {requirement}


First start
-----------

1. Unpack this folder where the server should live. The server keeps its files in
   the folder you start it from (or in the folder given with --dir).

2. Open a terminal in that folder and run

       {run}

   The first run writes server.properties and eula.txt and says that you have to
   agree to the Minecraft EULA (https://www.minecraft.net/eula). At a console it
   shows the link and asks EULA= : typing true accepts, writes eula.txt and goes
   on in the same run; anything else stops. Without a console it stops; accept
   with eula=true in eula.txt, with --eula true, or with the environment variable
   EULA=true. Nothing is downloaded before you agree.

3. The server now downloads Mojang's server jar (two of them in 26.3 mode) from
   Mojang into the cache folder, checks them, creates the world and listens on
   port 25565. The jars are Mojang's and are not part of this archive.

4. In Minecraft, add the server localhost:25565 (or the address of the machine)
   with a client of version 26.3. In a folder with a world of 26.4 or 26.4.1 the
   server starts as 26.4.1 by itself; for a new world of that version start it
   with --game-version 26.4.1.


Settings
--------

server.properties   in the server folder, with the usual keys.
plank.toml          optional, next to server.properties: game version, proxies
                    and other settings of Plank. It is not created for you.
plank.example.toml  every plank.toml key at its default, commented out.

Make a backup of a world before you open it with Plank.

On Windows a window opened by a double click stays open after an error until you
press Enter, for five minutes at most. The text is also in logs/latest.log.


Stopping
--------

Type stop in the console, or press Ctrl-C, and wait until the program ends. A
forced kill skips the final save.


Licences and source
-------------------

LICENSE                        GNU General Public License version 3 (Plank)
THIRD_PARTY_NOTICES.md         code ported from other projects
THIRD_PARTY_LICENSES.txt       the Rust crates linked into the program
RUST-LIBRARY-COPYRIGHT.html    the Rust standard library

The source code of this program is published with the release that this archive
comes from, under the tag v{version}.
