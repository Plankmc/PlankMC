# ADR 0022: Plugin hooks and events

- Status: Accepted (2026-11-29)
- Amends: [ADR 0001](0001-hexagonal-architecture.md) (the plugin host is a driven port),
  [ADR 0015](0015-block-interaction.md) and [ADR 0017](0017-scheduled-ticks-and-tick-phases.md)
  (both said "plugin events are not modelled; without plugins nothing is ever cancelled": the
  events are now modelled as hooks, and without plugins nothing is still ever cancelled)

## Context

M14 plans plugins: a Folia-shaped `plank-api` over WASM, then a JVM bridge for the public Paper
API. Plugins change behaviour at named points (Paper's events): before a mechanic commits, where
they can cancel it or change a value, and after it, where they observe. In compiled Rust there
is no Mixin-style patching (no runtime class metadata, inlining erases functions, and the domain
crates forbid `unsafe`), so every such point must be designed in.

The cost of adding these points grows with every mechanic: each cancellable event needs a place
where stopping is valid and the state rolls back cleanly (Paper's capture and replay exists only
for `BlockPlaceEvent`). M11 adds mobs, spawning, AI, breeding, villagers and raids, on the order
of 100k lines. Retrofitting events afterwards would mean re-auditing all of it. Plank already has
the seams: the serverbound packet dispatch, the login gate, the block mutation seam and its
outbox (ADR 0015), the capture and replay of placements, and a synchronous port called from the
domain that answers (`PlayerPort` and its `HurtOutcome`, ADR 0021).

## Decision

### Hooks and observers

- A **hook** is a synchronous pre-event at a named point. It gets an event of plain values and
  answers a `Decision<M>`: `Allow` (go on unchanged), `Cancel` (stop and roll back) or
  `Modify(M)` (go on with a changed value). Each hook documents what `Cancel` rolls back and
  what `M` is; a non-cancellable event treats `Cancel` as `Allow`.
- An **observer** gets post-events (`Observed`) after the fact. Post-events from the rules are
  queued in the existing outbox (`WorldEvents::observed`) and delivered with it; points in the
  application tell the observer directly once the mechanic finished.

### Where hooks live

- `plank_game::hooks` defines the `GameHooks` trait, `Decision`, the event types, `Observed` and
  the stable `HookId`s. The domain calls it from inside the rules (a block break, a placement, a
  damage step), so the trait belongs to the domain. `plank-app`'s use cases call the same trait
  at their points (login, join and quit, chat, commands, interactions, deaths, item drops and
  pickups).
- `WorldContext::hooks` holds an `Arc<dyn GameHooks>`, injected like the features port (M12)
  and in the spirit of `PlayerPort`. `AppPorts::hooks` holds the same `Arc`; the application
  copies it into every level's context.
- `plank-ports` defines the driven port `PluginHost`: what a host offers besides the hooks,
  today its plugin message channels (`ChannelHandler`, `ChannelMessage`). A host adapter
  (M14's `plank-plugins-wasm`, later a JVM host, or a Floodgate backend) implements both
  `PluginHost` and `GameHooks`, and the composition root installs both. `plank-ports` does not
  depend on `plank-game`, so the network, auth and storage adapters keep building in parallel
  with the domain; adapters may depend on the domain, so a host can implement the domain trait.
- `plank-server` installs `NoHooks` and `NoPlugins` until M14.

### A region-scoped context

Every hook call gets a `Scope`: the level the event happens in. No hook receives a global server
handle, and events carry ids (entity ids, UUIDs, block states, positions, item ids and counts)
and plain values, never references into game state. Hooks take `&self` and the trait is `Send +
Sync`, so a region-threaded driver (M13, ADR 0004) can call them from several regions at once.
A future host API that needs more than the event asks through its own scoped calls, never by
reaching into another region.

### The rule for new mechanics

Every mechanic that has a Paper event, from M11 on, must, in the same package:

1. name its hook point in [`plugin-hooks.md`](../plugin-hooks.md)'s catalogue with a stable id;
2. say whether it can be cancelled and what a cancel rolls back (matching what Paper sends the
   client after a cancel), and what a modification may change;
3. emit its post-event, into the outbox when it happens inside the rules.

A mechanic may ship with the hook marked "planned" in the catalogue only when the point is
written down (file, function and the place in Paper's order) and the rollback is known to be
possible; the hook itself then lands with the next package that touches the mechanic.

### Parity

With `NoHooks` the server behaves byte for byte as before: every hook allows, nothing is
observed, and `NoHooks::active() == false` lets each call site skip building the event
(`hooks.ask(...)`, `hooks.tell(...)`). The cost is one virtual call per point and no allocation.
No differential suite changes. Hook points sit where Paper fires its event, so a cancelled
event's client-visible result can be compared with Paper's.

### Security tiers

- **WASM plugins (M14, P1)** get least privilege: a manifest declares capabilities (the events
  they hook, commands, world writes, player data, network fetch, file storage in their own
  directory), and only those imports are linked; epoch interruption with a tick budget per call
  (fuel only in debug or test builds); `StoreLimits` memory caps; a trap or an overrun disables
  the plugin and logs it, never the server; no shared memory with game state (ids and snapshots
  only, as this ADR's events already are); signatures optional.
- **JVM plugins (P2)** are fully trusted, as on Paper (the Security Manager is gone since JDK
  24). Docs and configuration must say so. Only events a plugin listens to cross JNI.
- **Native dylibs** are trusted only, or not offered.
- Secrets a host or proxy helper reads (a Floodgate `key.pem`, like the Velocity secret) are
  stored and logged under ADR 0011's redaction rules.

### Plugin message channels

Play-state `custom_payload` packets are routed by channel to the handler a `PluginHost`
registered; the handler's answers go back to their players, and `send_plugin_message` sends a
payload to any online player. `minecraft:register` and `minecraft:unregister` are tracked per
player as Paper tracks them (NUL-separated names, Paper's name correction and validation, at
most 128 channels, an invalid name kicks with Paper's reason), and a joining player gets one
`minecraft:register` with the server's channels right after the login packet when there are
any. Without a host, payloads are dropped as before and nothing new goes out.

## Consequences

- M11 and later packages add their hook points as they write the mechanic, at a fraction of the
  retrofitting cost; the catalogue is the checklist reviewers use.
- The skeleton wires 12 points (pre-login, join, quit, chat, command, block break, block place,
  interact, damage, death, item drop and item pickup). The rest of the catalogue is planned.
- Tests use `RecordingHooks`, which logs every call and post-event and answers what a test sets.
  A Paper oracle for cancels (a test plugin that cancels each event, beside the seeded plugin
  planned for M11, decision U4) is not built yet; the catalogue records Paper's client-visible
  answer to each wired cancel from reading Paper's code, and the tests check Plank against it.
- Hosts (WASM, JVM) and their API stay M14; this ADR fixes only the seam they plug into.
- M11's mob work (spawning, targeting, breeding, villagers, raids) adds its catalogue rows and
  hooks as it goes; the ADR M11a planned at its close takes the next free number.
