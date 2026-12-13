# Architecture Decision Records

Each ADR records one significant decision: its context, the decision and its consequences.
ADRs are immutable once accepted; a later ADR supersedes an earlier one instead of editing it.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-hexagonal-architecture.md) | Hexagonal architecture and dependency rules | Accepted, amended by 0022 |
| [0002](0002-protocol-as-published-language.md) | The protocol crate is the published language | Accepted |
| [0003](0003-no-ecs-in-v1.md) | No ECS framework in v1 | Accepted |
| [0004](0004-tick-drivers-and-regions.md) | Tick drivers and the region-ready design | Accepted |
| [0005](0005-committed-codegen.md) | Generated code is committed | Accepted |
| [0006](0006-clean-room-policy.md) | Clean-room and reference policy | Accepted, amended by 0013 |
| [0007](0007-gplv3.md) | GPLv3 license | Accepted |
| [0008](0008-storage-and-io-threads.md) | Storage ports and IO threads | Accepted |
| [0009](0009-persistence-safety.md) | Persistence safety | Accepted |
| [0010](0010-entities-and-poi.md) | Entities and POI storage | Accepted, amended by 0020 |
| [0011](0011-auth-crypto-and-proxies.md) | Authentication crypto, advisories and proxies | Accepted |
| [0012](0012-commands.md) | Commands | Accepted |
| [0013](0013-data-probe.md) | Data probe | Accepted |
| [0014](0014-items-and-game-domain.md) | Items and the game domain | Accepted |
| [0015](0015-block-interaction.md) | Block interaction | Accepted, amended by 0017, 0018 and 0022 |
| [0016](0016-light-engine.md) | Light engine | Accepted |
| [0017](0017-scheduled-ticks-and-tick-phases.md) | Scheduled ticks and tick phases | Accepted, amended by 0019, 0020, 0022 and 0023 |
| [0018](0018-fluids-redstone-and-live-block-entities.md) | Fluids, redstone and live block entities | Accepted, amended by 0019 |
| [0019](0019-growth-fire-and-ticking-block-entities.md) | Growth, fire and ticking block entities | Accepted, amended by 0026 |
| [0020](0020-entities-living-and-damage.md) | Entities, living players and damage | Accepted, amended by 0021, 0023 and 0026 |
| [0021](0021-projectiles-and-the-player-port.md) | Projectiles and the player port | Accepted |
| [0022](0022-plugin-hooks-and-events.md) | Plugin hooks and events | Accepted, amended by 0024, 0025 and 0026 |
| [0023](0023-mobs-ai-and-pathfinding.md) | Mobs, AI and pathfinding | Accepted, amended by 0024, 0025 and 0026 |
| [0024](0024-natural-spawning-and-despawning.md) | Natural spawning and despawning | Accepted, amended by 0025 |
| [0025](0025-hostile-mobs-and-lightning.md) | Hostile mobs and lightning | Accepted |
| [0026](0026-bosses-the-warden-and-sculk.md) | Bosses, the warden and sculk | Accepted |
| [0027](0027-passive-mobs-pets-mounts-and-vehicles.md) | Passive mobs, pets, mounts and vehicles | Accepted |
| [0028](0028-villagers-trades-and-raids.md) | Villagers, trades and raids | Accepted |
| [0029](0029-deterministic-lockstep-differential.md) | Deterministic lockstep differential | Proposed (experimental) |
| [0030](0030-multi-version-26.3-26.4.md) | Multi-version in one build (26.3 and 26.4) | Proposed |
