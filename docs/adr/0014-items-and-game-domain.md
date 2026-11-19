# ADR 0014: Items and the game domain

- Status: Accepted (2026-11-18)

## Context

M7 brings item stacks, inventories, menus, block interaction and recipes. The rules that decide
what a click, a break or a craft does must be testable without sockets or files, like the
rest of the domain (ADR 0001), and must later run inside a region (ADR 0004).

Items are the hardest data model of the milestone. A 26.3 stack is an item, a count and a patch
of data components; there are 122 component types, and each value needs four forms:

- NBT, in player files, container block entities and item entities on disk;
- JSON, the form in which the data generator reports every item's default components;
- the network stream form, in every packet that carries a stack;
- a CRC32C hash: in `container_click` the client sends *hashed* stacks (per component, the
  hash of the value encoded with its persistent codec), and the server must tell whether the
  client's idea of a slot matches its own.

`plank-protocol` is the published language (ADR 0002) and depends on foundation crates only, so
it cannot know the component types. Worlds also hold stacks Plank may fail to decode (a value
out of range, or a type Plank models only partly), and vanilla drops such entries when it loads
them, losing them at the next save.

## Decision

### Two new domain crates (design D4)

- **`plank-items`**: stacks (`ItemStack`, `ComponentPatch`, `ItemStackTemplate`), the component
  types with their codecs and hashes, inventory slots (`ItemSlot`) and creative-mode validation.
  It depends on `plank-types`, `plank-nbt`, `plank-data`, `serde_json` and `uuid`.
- **`plank-game`**: the block mutation seam and update queue, block behaviour, digging and
  placement rules, block loot, menus and player inventories, container blocks, recipes and item
  entities. It depends on `plank-items`, `plank-world` and the foundation crates.
- Both are domain crates: `#![forbid(unsafe_code)]`, no I/O, no async runtime, no wall clock
  (the digging clock is passed in by the application), read-only lookup tables built on first
  use. `cargo xtask check-arch` lets a domain crate depend on another domain crate.
- The light engine is not a third crate: it works on chunks and lives in `plank-world`
  (ADR 0016).
- The domain never sends packets. Rules append their effects, in the order vanilla would send
  or perform them, to outboxes (`WorldEvents` for block changes, `MenuOutput` for menus) and the
  application encodes them.

### Stacks cross the protocol boundary pre-encoded (D5)

- Clientbound stacks are `EncodedStack` bytes (also the item values inside entity data and
  recipe slot displays, and `EncodedStackTemplate` for templates), produced by `plank-items`.
- `set_creative_mode_slot`, the only packet in which a client sends a full stack, is decoded
  structurally into a `DelimitedStack` (count, item, the added components as `(type, bytes)`
  pairs, the removed types): each added value is length-prefixed in that packet, so the protocol
  crate can split it without knowing the types. `plank-items` then decodes and validates it.
- `container_click` carries `HashedStack`s, compared with `plank-items` hashes.
- To skip over an encoded stack (tests that decode Paper's packets), the protocol crate needs
  the length of each component value; the caller passes a measure to `read_with`, or test
  tooling installs `plank-items`' measure once.

### One schema per component type (D17)

- Every one of the 122 types has a schema; transient types exist in memory and on the wire
  only. A schema is written once against an ops trait in the spirit of DataFixerUpper's
  `DynamicOps`, with three targets: `NbtOps`, `JsonOps` and `HashOps`. A separate stream codec
  gives the network form. Records are declared with a small `record!` macro rather than a new
  procedural macro.
- Values are typed and compare structurally, like Java `equals`. Structured values are shared
  (`Arc`), with a pointer-equality fast path, so cloning stacks and default maps is cheap.
- Patches are normalised against the item's defaults (an added value equal to the default is
  dropped, a removal of a type the item lacks is dropped), as vanilla's patched component maps
  do. Range checks run when encoding and when decoding.
- The defaults come from the generator's component reports, extracted to
  `data/<version>/item_components.json` and copied by codegen into the crate (ADR 0005). They
  are decoded once, on first use; decoding every default and re-encoding it is itself the
  round-trip test of every codec.

### Hashes (D18)

- `HashOps` reproduces the client's hashing: a type tag per value, numbers fed little-endian,
  nested values contributing their own hash, map entries sorted by key hash and then value hash,
  and CRC32C (Castagnoli) over the result. CRC32C is implemented in the crate with a 256-entry
  table: the external crate was not available offline, and the table is small.
- A value Plank cannot hash makes the remote slot "differs": the server resends the slot and
  the client heals. A hashing gap costs one resync, never a desync.

### Undecodable stacks are locked, not lost (D19)

- `ItemSlot` is `Empty`, `Stack` or `Locked(RawStack)`. A locked slot keeps the original NBT
  entry, `Slot` byte included, and is written back unchanged in its place, in the player's
  `Inventory`, `EnderItems` and `equipment` and in a container's `Items`.
- The client sees the bare item (id and count) when the id is known, otherwise an empty slot.
  Every click, quick move, swap, creative set, drop or pick that touches a locked slot is
  refused with a resync; quick moves and picks treat it as occupied. The count is logged once per
  holder per load.
- An item entity whose `Item` cannot be decoded stays an opaque entity: saved as read, not sent.

## Consequences

- Stacks from Paper worlds round-trip; nothing Plank cannot read is dropped. Locked slots are a
  Plank-only behaviour a player can see, listed in the known differences.
- Adding or changing a component type is local: a value type with its codec and stream codec,
  one variant and one arm in each dispatch (the steps are in `plank-items/src/components/mod.rs`).
- Item hashes have been checked against Paper only for the values the scripted test client
  could produce (twelve component values in the M7 captures). Checking the official client's own
  hashing and its drag packets needs a capture session with a real 26.3 client, which is still
  open; until then the differential suites tolerate the self-healing resend.
- Holder-set tags inside components are not checked against registry tags, and inline dialogs
  in text hash through their NBT tree; both are listed in the known differences.
- `plank-game` is where later game rules go (redstone and fluids in M9, mobs in M11); its
  outboxes and the `BlockWorld` seam of [ADR 0015](0015-block-interaction.md) keep those rules
  independent of the application.
