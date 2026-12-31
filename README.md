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

## LAN party setup
1. Download the release zips for every platform your players use (GitHub Releases,
   built from a `v*` tag) and put them in `dist/` next to the server.
2. Run `bomberguy-server --name "LAN 2026" --dist-dir dist` on the server box.
3. Players open `http://<server>:47802/` to download the matching client.
   Client and server must come from the same build, or the client is refused with a
   download link.

Ports: UDP 47800 (discovery), TCP+UDP 47801 (game), TCP 47802 (HTTP).

## Docs
- [Architecture and invariants](docs/ARCHITECTURE.md)
- [Asset specification](docs/ASSETS.md)

## License
MIT, see [LICENSE](LICENSE).
