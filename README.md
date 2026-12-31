# Bomberguy

A LAN-party arena bomb game for up to 20 players on one network. Authoritative server,
deterministic simulation, client-side prediction, revenge ghosts, sudden death, teams,
bots and replays. Fully offline.

## Quick start

```sh
# Dedicated server (also serves client downloads from ./dist on port 47802)
cargo run --release -p bg-server -- --name "LAN 2026" --dist-dir dist

# Game client (finds LAN servers automatically, or use "Host game")
cargo run --release -p bg-client
```

Ports: UDP 47800 (discovery), TCP+UDP 47801 (game), TCP 47802 (HTTP).

## Docs
- [Architecture and invariants](docs/ARCHITECTURE.md)
- [Asset specification](docs/ASSETS.md)

## License
MIT, see [LICENSE](LICENSE).
