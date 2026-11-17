# ADR 0012: Commands

- Status: Accepted (2026-11-17)

## Context

M6 adds vanilla commands: the Brigadier command graph, Minecraft's argument types, the
`commands` tree packet, suggestions, the console and RCON, and the admin lists (ops, whitelist,
bans). Vanilla runs commands on the main thread against a `CommandSourceStack` and pushes
feedback straight to players and the console. Plank needs the same observable behaviour while
keeping the hexagonal rules (ADR 0001) and a game loop without tokio.

## Decision

### A faithful Brigadier port (`plank-brigadier`)

Mojang's Brigadier 1.3.11 is MIT licensed, so it is ported closely rather than reimplemented:
the same node model (children in insertion order, merge on add, redirects and forks), the same
parse candidate selection, the same error kinds and the upstream test suite, ported to Rust.
The crate is a foundation crate with no internal dependencies. Attribution is in each ported
file and in `THIRD_PARTY_NOTICES.md`.

Positions are **UTF-16 code units** everywhere (cursors, ranges, error context, suggestion
start/length), because the client and Paper count that way; the reader stores the input as
UTF-16. Java string semantics that leak into behaviour (`Character.isWhitespace`,
`toLowerCase(Locale.ROOT)`, `compareToIgnoreCase`) are mirrored.

Suggestions are computed synchronously (Brigadier uses futures); requirements are data
(`Always`, `Level(n)`, `Custom`) so a tree can be filtered per permission level without
running closures.

### One encoded tree per op level

Every vanilla requirement is an op-level check, so the tree a player sees depends only on their
level. Plank builds and encodes the `commands` packet once per level (0–4) and sends the cached
bytes after `entity_event` 24+level on join and on `/op`/`/deop`. The tree is vanilla's: no
`minecraft:` namespaced copies and no Bukkit/Paper commands.

### Feedback as data

Commands do not write packets. They return or record feedback (`success(msg, broadcast)`,
`failure(msg)`, a system message to one player), and one function applies vanilla's delivery
rules: the sender accepts it or not, `send_command_feedback`, the grey italic `chat.type.admin`
broadcast to other ops, `log_admin_commands` and the console. Parse errors are sent like Paper:
one red message with the error and the `<--[HERE]` context.

The console and RCON render translatable feedback in English from a table generated from the
server jar's `en_us.json` (only the keys Plank uses). Commands that finish later (`/save-all
flush`, future profile lookups) return a pending token that a completion resumes.

### Argument types in the application

Minecraft argument types (selectors, coordinates, components, game profiles, resources) need
game data, so they live in `plank-app` next to the commands. Their parsers are pure; evaluation
reads a small `CommandWorld` view of the game (online players, levels, a random source), never
the whole state.

### Admin lists and the console

The four list files are a new adapter, `plank-userfiles`, behind an `AdminListStore` port: the
application holds the lists, the adapter loads them at startup and writes them off the game
thread with Gson-compatible JSON and Paper's semantics. Logins are checked in vanilla's order
in the frontend against a snapshot the game thread publishes, and again when the player joins.
RCON is a `plank-net` listener that hands commands to the game loop through a driving port; the
console does the same from `plank-server`.

## Consequences

- Behaviour matches vanilla and Paper closely enough for differential tests to compare trees,
  feedback, errors and suggestions directly.
- The per-level tree cache breaks if a future requirement depends on more than the op level
  (plugins); `Requirement::Custom` exists for that and would then bypass the cache.
- Signed command arguments are parsed but their signatures are not verified yet; such messages
  are relayed unsigned (listed in the known differences).
- The English table must be regenerated with the data when the target version changes.
