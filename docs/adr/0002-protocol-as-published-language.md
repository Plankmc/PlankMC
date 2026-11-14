# ADR 0002: The protocol crate is the published language

- Status: Accepted (2026-11-14)

## Context

Strict hexagonal designs mirror every outgoing message as an application DTO and translate it
in the adapter. Minecraft has about 200 packets, and Plank targets one protocol version at a
time.

## Decision

`plank-protocol` is a *contract* layer (pure, sans-IO). The application builds packet values
from it and encodes them with its pure codecs; the network adapter only frames, compresses,
encrypts and writes bytes. Outbound messages therefore carry encoded packets (`Bytes`), which
also lets one encoding be shared by many players (broadcasts).

## Consequences

- No duplicate packet model; one place defines every wire format.
- Encoding happens on the game thread. If profiling shows it matters, heavy packets (chunks)
  can be encoded on worker threads without changing this decision.
- Multi-version support stays out of scope (use a ViaVersion proxy).
