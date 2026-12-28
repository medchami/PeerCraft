# PeerCraft Agent Rules

## Crate Boundaries (Strict Layering)
- `bt-core`: Pure-data Rust only. Zero `tokio`, zero networking, zero disk I/O, zero `egui`.
- `bt-net`: Async networking only (HTTP/HTTPS & UDP trackers, TCP/uTP peer wire, MSE/PE, proxies, DHT, LSD, hole-punching, UPnP/NAT-PMP, metadata fetch). Depends only on `bt-core` (+ async/network crates). Never imports `bt-storage` or `bt-ui`.
- `bt-storage`: Disk I/O, file-offset mapping, `.peercraft.parts` sidecars, and piece verification. Depends only on `bt-core`.
- `bt-engine`: Async coordinator orchestrating `bt-core`, `bt-net`, and `bt-storage` behind `EngineCommand` / `EngineSnapshot` / `EngineEvent` channels.
- `bt-ui`: Thin `egui` frontend. Depends only on `bt-core` for UI state/commands (and `bt-engine` only in the app entrypoint to wire channels). Never touches peer/tracker sockets or torrent payload files directly.
- `bt-cli`: Standalone CLI (`peercraft-cli`) for inspecting and downloading `.torrent` files. Depends only on `bt-core`, `bt-engine`, and `tokio`.

## Error Handling & Style
- **No `.unwrap()` or `.expect()` in non-test library code** (allowed only inside `#[cfg(test)]`).
- Use typed error enums (prefer `thiserror` when adding new error types) and propagate errors with `?`.
- Keep all code formatted with `cargo fmt`.

## Verification (Required After Every Change)
Run and pass all checks with zero warnings before finishing:
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`

## Protocol Scope (Do Not Invent Non-Standard Behavior)
- **Implemented / Active:**
  - **BEP 3:** Core bencode, `.torrent` parsing/creation, HTTP/HTTPS trackers (`rustls`/`ring`, scrape & redirects), TCP peer wire.
  - **BEP 5:** Mainline Kademlia UDP DHT (bootstrap, `get_peers`, persistent routing table).
  - **BEP 9 & BEP 10:** Extension protocol and `ut_metadata` (magnet metadata fetch/serve).
  - **BEP 11:** Peer Exchange (`ut_pex`, IPv4 + IPv6; strictly disabled on `private = 1` torrents).
  - **BEP 12 & BEP 15:** Multitracker `announce-list` and UDP trackers (announce + scrape).
  - **BEP 14:** Local Peer Discovery (LSD; strictly disabled on `private = 1` torrents).
  - **BEP 23 & BEP 53:** Compact peer lists (IPv4 + IPv6) and magnet URIs.
  - **BEP 29:** uTP (Micro Transport Protocol with LEDBAT congestion control and SACK).
  - **BEP 55:** Peer hole-punching (`ut_holepunch`).
  - **Transport & Networking:** MSE/PE (RC4 stream encryption), SOCKS5/HTTP proxies (with DNS/UDP leak suppression), IPv6 dual-stack, and UPnP IGD / NAT-PMP port mapping.
