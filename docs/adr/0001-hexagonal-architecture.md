# ADR 0001: Hexagonal architecture and dependency rules

- Status: Accepted (2026-11-14)

## Context

Plank must port a very large amount of game behaviour over years while infrastructure changes
underneath it: networking, storage formats, authentication, proxies, plugin hosts, and
eventually a multithreaded scheduler. Mixing game rules with I/O makes both hard to change and
hard to test.

## Decision

Organise the workspace in layers (foundation → contract → domain → ports → application →
adapters → composition root) with the dependency rules in
[`architecture.md`](../architecture.md). The application core is synchronous and never depends
on tokio or on adapters. Adapters talk to the core only through traits in `plank-ports`.
`cargo xtask check-arch` and cargo-deny enforce the rules in CI.

## Consequences

- Game logic is testable without sockets, files or runtimes.
- Infrastructure changes (replacing tokio, adding Anvil storage) touch adapters only.
- Some boilerplate: DTOs and traits at the boundary, and wiring in `plank-server`.
