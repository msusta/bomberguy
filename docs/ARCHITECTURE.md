# Bomberguy architecture

Bomberguy is a LAN-party arena bomb game for up to 20 players (protocol capacity 32)
on a single L2 segment. This document is the contract every crate is built against.
If code and this document disagree, fix one of them in the same change.

## 1. Goals and non-goals

Goals
- Feels instant on wired LAN: own movement reacts in the same frame (prediction),
  authoritative confirmation within ~2 ticks.
- Correct under Wi-Fi conditions: 5% loss, 30 ms jitter must stay playable.
- Fully offline. No accounts, no internet, no telemetry.
- One server binary (dedicated) that is also embeddable in the client ("Host game").
- Every match is replayable from a small input log.

Non-goals (for now)
- Internet play, NAT traversal, matchmaking.
- Anti-cheat beyond server authority.
- Mod scripting. Data-driven rules, maps and assets are enough.

## 2. Tech stack

| Concern | Choice |
|---|---|
| Language | Rust, edition 2024, stable toolchain (`rust-toolchain.toml`) |
| Rendering, window, audio | macroquad 0.4 (audio feature) |
| Gamepads | gilrs |
| Serialization | serde + postcard (compact, deterministic) |
| Compression (state sync) | lz4_flex |
| Threads/channels | std threads + crossbeam-channel. No async runtime. |
| HTTP (client download, scoreboard JSON) | tiny_http |
| Config/rules files | TOML |
| CLI | clap |
| Logging | log + env_logger |

Targets: Linux x86_64/aarch64, Windows x86_64, macOS aarch64.

## 3. Crates

```
crates/
  bg-sim          pure deterministic simulation (rules, map, match flow)   no I/O
  bg-proto        wire messages, framing, ports, discovery, replay format, netsim
  bg-server       lib + `bomberguy-server` binary: lobby, tick loop, net, http, stats, replays
  bg-client-core  headless client: discovery, connection, clock sync, prediction
  bg-bot          bot AI (World -> Input) + `bomberguy-bots` headless load-test binary
  bg-client       `bomberguy` game binary: rendering, UI, input, audio, assets, embedded server
assets/
  rules/default.toml   all gameplay tunables (mirrors bg_sim::Rules)
  maps/*.txt           handmade maps
  gfx/, sfx/, music/   client assets (see docs/ASSETS.md)
```

Dependency graph (arrows = depends on):

```
bg-client ──► bg-client-core ──► bg-proto ──► bg-sim
    │                                ▲
    ├──► bg-server ──────────────────┘
    └──► bg-bot ──► bg-sim
bg-server ──► bg-bot   (server-side bots)
```

## 4. Simulation model (bg-sim)

- Fixed tick: `TICK_HZ = 60`. Tick numbers are `u32`, counted from match start (tick 0 = initial state).
- `World::new(&MatchConfig) -> World` and `World::step(&mut self, &TickInput, &mut Vec<Event>)`.
- The whole match lives inside `World`: countdown, rounds, sudden death, round results,
  scores, match end. The server never mutates game state except through `step`.
- Determinism invariants (enforced by review and tests):
  - No floating point anywhere in bg-sim (`#![deny(clippy::float_arithmetic)]`).
  - Positions in sub-tile units: `SUB = 1024` units per tile. Tile (x, y) has its
    center at `(x*SUB + SUB/2, y*SUB + SUB/2)`.
  - Randomness only from the in-crate `Rng` (PCG32) seeded from `MatchConfig::seed`, stored in `World`.
  - No `HashMap`/`HashSet` iteration. Use `Vec` or `BTreeMap`.
  - No wall clock, threads, I/O, env vars, or global state.
  - Player processing order is ascending `PlayerId`. Conflicts (two players
    entering the same powerup tile on the same tick) resolve by that order.
- `World::checksum()` = FNV-1a 64 over `postcard::to_stdvec(self)`. Used for desync detection.
- `World` is `Clone + Serialize + Deserialize + PartialEq`. A clone is cheap (few KB).
- All tunables live in `Rules` (serde, `#[serde(default)]`), loaded from TOML by the
  caller and shipped inside `MatchConfig`. Clients never read rules from local disk
  for a networked match; they use what the server sent.
- Test requirement: `assets/rules/default.toml` parses to exactly `Rules::default()`.

### Gameplay summary (implemented by bg-sim)
- Movement: continuous, 4-directional, with corner assist. If the pressed direction is
  blocked but the player is within `corner_assist` sub-units of a lane, the player
  slides toward the lane. When both axes are pressed, prefer the most recently
  pressed direction that is not blocked (sim tracks `last_dir`).
- Bombs: fuse, cross-shaped flames of `fire` range stopped by hard blocks; soft blocks
  stop flames and are destroyed (pierce bombs continue through soft blocks). Chain
  reactions on the same tick. Flames linger `flame_ticks`.
- Powerups: bomb+, fire+, speed+, kick, punch, glove (pick up/throw), remote, line
  bomb, pierce, full fire, skull (curses: reverse, slow, fast, diarrhea, no-bomb,
  short fuse, small fire, swap on touch). Each toggle and weight comes from `Rules`.
  Flames destroy powerups lying on the floor.
- Death: touching a flame or being crushed by a falling block. The flame's credited
  owner is the killer (see "Kill credit" below).
- Revenge ghosts (toggle): dead players ride the outer border, can throw a bomb
  inward with cooldown. If a ghost's bomb kills a living player and
  `ghost_revive_on_kill` is set, the ghost revives at the victim's position.
- Rounds: Countdown → Playing → (time limit) SuddenDeath with falling blocks in an
  inward spiral that leaves a small central area free → RoundOver → next round or MatchOver. First to `rounds_to_win`.
  If the last players die on the same tick, the round is a draw.
- Modes: FFA and Teams (2–4 teams, `friendly_fire` toggle). Team round win when
  only members of one team are alive.
- Maps: generated (size scales with player count via `Rules::map_size_table`) or a
  fixed `MapData` from `assets/maps/*.txt`.

### Sim details (decisions made in bg-sim)
- Tick order: commands, flame decay, curse expiry, living players by id (BOMB/ACTION,
  move/kick, pickup), ghosts, bomb motion, explosions (chain queue), sudden-death
  block, flame deaths and ghost revives, player contact, time limit, round end,
  sudden-death time cap.
- BOMB/ACTION are handled before movement, using the player's tile and facing at the
  start of the tick: pressing a direction and BOMB together places the bomb on the
  tile the player is leaving, and a punch/throw/line bomb uses the previous facing.
- Countdown and RoundOver freeze players and bombs. Join applies at the next round
  start, except during round 1's countdown where it regenerates the round at once.
- BOMB: place; pressing it again on your own bomb with line bomb places the line;
  with glove, pressing it on any bomb (or holding it `glove_hold_ticks`) picks it up,
  releasing throws `throw_distance` tiles. ACTION: stop bombs you kicked, punch the
  bomb in front of you, otherwise detonate all your remote bombs.
- Thrown/punched bombs wrap around the map edges and bounce one tile further when
  landing on a block, a bomb or a player (players are stunned). Kicked bombs stop at
  blocks, bombs and players. Carried bombs' fuses pause.
- Remote and pierce are exclusive (the latest pickup wins). Remote bombs of a dead
  player get a normal fuse.
- Skull contact: a cursed player touching an uncursed one gives them the same curse
  (both have it). Swap: touching swaps positions once and uses up the swap curse.
- Ghost: killed players ride the border ring (`World::ghost_position`,
  `Grid::border_side`), throw bombs 1..3 tiles inward; a ghost whose bomb kills a
  living player revives at the victim's spot with base stats and
  `revive_invulnerable_ticks` of flame immunity. A ghost can throw only when its
  cooldown is over, it has no ghost bomb of its own on the field (flying or on the
  ground), and fewer than `max_ghost_bombs` (default 2) ghost bombs exist in total;
  ghosts are served in id order. A refused press does not start the cooldown
  (`World::ghost_can_throw`). Ghost bombs bounce off players like other thrown bombs
  but only stun with `ghost_bomb_stuns` (default off).
- Kill credit (`Grid::flame_owner`, used for `PlayerDied::killer` and stats). Every
  exploding bomb carries a credit, written into each flame tile it creates:
  - a bomb whose fuse ran out, or a remote bomb detonated by its owner: the bomb's
    owner (with `ghost` set for ghost bombs);
  - a bomb set off by a lingering flame from an earlier tick: that flame's credit;
  - a bomb hit by a flame on this tick (chain reaction): the credit of the bomb whose
    flame hit it, so a whole chain is credited to whoever started it.
  Explosions of one tick are processed in bomb-list order (ascending bomb id) for the
  bombs due this tick, then chained bombs breadth-first. Where flames of the same tick
  overlap, the first flame set keeps the credit; a flame from a later tick overwrites
  the credit of a lingering one. A player killed by a flame credited to themselves is
  a suicide (e.g. A's bomb chains B's bomb and A dies in B's flames). Kills by a
  teammate's credit count for neither side; with `friendly_fire` off such flames do
  not kill. `BombExploded::owner` still names the bomb's real owner. Deaths from
  falling blocks and `Leave` have no killer.
- Sudden death: blocks fall every `sudden_death_interval` ticks along
  `Grid::sudden_death_tile` (skipping tiles that are already hard). The spiral stops
  once only `sudden_death_keep_tiles` (default 15) non-hard tiles are left inside the
  outer wall, so the end of the spiral stays free for a final fight
  (`World::upcoming_block_drops` predicts the schedule). `sudden_death_max_ticks`
  (default 9000, 0 = off) after sudden death started the round ends as a draw; this
  is checked after the normal round-end check, so a decisive result on that tick wins.
  Players crushed by the same block on the same tick still make a draw.
- Sudden death removes bombs under falling blocks without exploding them.
- `Command::SetConnected { slot, connected }` sets `Player::connected`; it is
  informational for UIs and has no gameplay effect.
- A round that starts with fewer than 2 sides (practice) ends when nobody is alive
  or a player is waiting to join.

## 5. Networking model

Authoritative server with deterministic input relay.

- TCP control connection (port 47801): handshake, lobby, chat, match start, state sync, admin.
  Frames: `u32` little-endian length + postcard payload. Max frame 16 MiB.
- UDP game channel (port 47801): client inputs up, tick frames down.
- UDP discovery (port 47800): broadcast request, unicast response. Clients send the
  request to 255.255.255.255, 127.0.0.1 and the broadcast address of every IPv4
  interface (`bg_proto::lan`, via the `if-addrs` crate).
- HTTP (port 47802): client downloads (`dist/`), scoreboard and server info JSON.

### Tick loop (server)
At tick `T` the server builds `TickInput` from the latest input it holds for each
slot at tick `T`. If none arrived, it repeats that slot's last applied input with the
BOMB and ACTION bits cleared (no duplicate bomb drops). Server-side bots compute their
input from the current world. Commands (joins, leaves, disconnects) are attached to the
frame. The server steps the world, then records
`Frame { tick, inputs, commands, checksum }`.

### Frames down (UDP)
Every tick the server sends each client a `FramesPacket` with all frames after the
client's last acknowledged frame (up to `MAX_FRAMES_PER_PACKET = 32`). This makes
loss recovery automatic. If a client is more than 32 frames behind, the packet instead
carries the *newest* frames that fit (so the client sees the current tick and the
gap). On a gap more than 32 behind, a checksum mismatch, or a confirmed world more
than `CATCHUP_SYNC_TICKS = 60` behind the newest server tick, the client requests a
`StateSync` over TCP and the server replies with the full world (lz4-compressed
postcard). Skipping a large backlog this way is cheaper than simulating it.

Each client runs the same sim on confirmed frames, so it has the exact authoritative
world and the exact event stream with almost no bandwidth (~40 bytes per tick for 20 players).

### Inputs up (UDP)
The client sends an `InputPacket` every local tick with all of its unacknowledged
inputs (up to `MAX_INPUT_REDUNDANCY = 16` ticks). The server acknowledges the latest
input tick it holds and reports `lead`: how many ticks ahead of the server's current
tick that client's newest input arrived (negative = late). The client adjusts its
local tick clock by up to ±5% to keep `lead` near a target (default 2 ticks, raised
adaptively with jitter and late inputs, max 6). A lead error above 30 ticks, or above
8 ticks for 4 reports in a row, snaps the clock instead.

Spectators (no slots) send an `Input` packet with an empty `inputs` list once per
local tick. It only carries `frame_ack`, so frames, acks and the UDP RTT keep flowing.

### Client work per poll
`Client::poll` does bounded work however long ago the previous poll was: at most
`MAX_APPLY_PER_POLL = 8` confirmed frames (the rest stay buffered for later polls; only
the last frame of a batch is cloned for interpolation and checksum-checked; a
divergence persists, so checking batch ends still detects it), at most 8 individually
sampled local ticks (a longer stall is gap-filled with the previous movement; those
inputs are late anyway), and at most `MAX_PREDICT_STEPS_PER_POLL = 16` prediction
steps (a deeper prediction completes over the next polls). The local clock keeps real
time. Received UDP datagrams are queued up to 256; extras are dropped (every Frames
packet repeats all unacknowledged frames). A client that cannot keep up therefore
degrades to fewer, shallower predictions and periodic `StateSync`s instead of falling
further behind on every poll.

### Prediction (client)
- `confirmed`: world at the latest contiguous authoritative frame `C`.
- `predicted`: `confirmed` cloned and stepped through `C+1..=L` (L = local tick),
  using the client's own recorded inputs and, for other slots, their last confirmed
  input with BOMB/ACTION cleared.
- Rendering uses `predicted`, interpolated between ticks L-1 and L, with visual
  smoothing of remote players' corrections.
- Events from `confirmed` are authoritative and are delivered exactly once.
  Predicted events (own bomb placement) may be shown early for feedback only.
  Deaths and round results are shown only when confirmed.

### Versioning
- `PROTOCOL_VERSION` in bg-proto plus a build id (crate version + git hash).
  Version 2 added `S2C::Ping`/`C2S::Pong` and `Command::SetConnected` in frames.
- A client connects only if both match exactly, because sim changes break determinism.
  On mismatch the server returns its version and its HTTP download URL.

### Identity, host, reconnect
- No accounts. Players pick a name; the server deduplicates names by suffixing.
- Host = the embedded-server owner, or on a dedicated server the first client that
  connects, or anyone who presents `--admin-password`.
- On TCP disconnect during a match the slot stays alive with neutral input for
  `reconnect_grace_secs` (default 30). Reconnect with the `ReconnectToken` from
  `Welcome` resumes the slot. After the grace period the server issues `Command::Leave`.
  The server also issues `Command::SetConnected { slot, connected: false }` when the TCP
  connection drops and `connected: true` on reconnect; clients draw such players dimmed
  with a "disconnected" tag.
- `C2S::Leave` (sent by `Client::disconnect`, which waits up to 200 ms for it to be
  written and the socket shut down) removes the client and frees its slots at once.
- Joining during a match: spectator immediately (StateSync), playing from the next
  round via `Command::Join` (sim applies joins at the next round start).

### Local multiplayer
One client may control up to `MAX_LOCAL_PLAYERS = 4` slots. All of them share one
connection; `InputPacket` carries one input per local player per tick.

## 6. Replays
Server writes `replays/<utc-timestamp>.bgr`: header (magic, protocol, build,
`MatchConfig`) followed by length-prefixed postcard `Frame`s. Any build with the same
build id can replay it bit-exactly. The client has a replay viewer.

## 7. Server (bg-server)
- Threads: TCP acceptor, one reader thread per TCP connection, a UDP receive thread,
  the discovery responder, the HTTP thread, and the game thread. The game thread owns
  the `World` and the lobby state and is the only writer of both; the other threads
  talk to it through crossbeam channels.
- Game thread timing: fixed 60 Hz with sleep + spin for the final ~1 ms to keep jitter
  under 0.5 ms. If it falls behind by more than 5 ticks it logs and catches up without
  sending intermediate frames twice.
- Persistent stats: `stats.json` keyed by player name (matches, wins, round wins,
  kills, deaths, suicides). Exposed via `S2C::Scoreboard` and `GET /api/scoreboard`.
- CLI: `bomberguy-server --name "LAN 2026" --bind 0.0.0.0 --dist-dir dist --admin-password ... --rules assets/rules/default.toml --maps assets/maps --bots 0`.

### Server details (as implemented)
- Timing: server tick `S` = `world.tick` (newest simulated). An input for tick `T` is used
  only if it is processed while `S < T`; `T <= S` is dropped as late, `T > S + 120` is dropped.
  `lead` = newest input tick of the packet that raised `input_ack`, minus `S` at processing
  time (1 = just in time, <= 0 = late). `input_ack` = newest input tick received (late ones
  included, too-far-future ones not). `frame_ack` from the client only ever moves forward
  and is clamped to `S`. `server_tick` in `Frames` = `S` after the tick was stepped.
- Every tick each UDP-bound client gets one `Frames` packet (even with no frames, so acks
  and lead keep flowing). Frames start at `frame_ack+1`; if the client is more than 32
  behind it gets the newest frames that fit and must request a `StateSync`.
- `StateSync` requests are rate-limited to one per 500 ms per client; extra requests are
  coalesced into one deferred sync. Sending a sync advances that client's `frame_ack` to its tick.
- Join during a match: `Welcome`, `Lobby`, `Scoreboard`, then `StateSync` (no `MatchStart`).
  If free slots exist, `Command::Join` is queued immediately (the sim activates the player
  at the next round) and `your_slots` in that `StateSync` already lists them; otherwise
  `SlotsChanged` follows when a slot frees up. Reconnect uses the same sequence with the old slots.
- After a match ends the server re-sends the tail frames for 1 s to clients that have not
  acknowledged them; `MatchEnd`, `Scoreboard` and `Lobby` are sent immediately.
- `ping_ms` in the lobby: during a match from UDP frame acks (time from first send of
  frame `A` until a packet acknowledging `A` arrives, min over 1 s). Otherwise (or if no
  UDP sample for 3 s) from TCP: the server sends `S2C::Ping { server_time_us }` to every
  client once per second and the client echoes it in `C2S::Pong`; the value includes
  up to one client poll of delay. Echoes from the future or older than 10 s are ignored.
- `ServerHandle::lan_addrs()` lists the addresses other machines can use (every
  non-loopback IPv4 interface with the game port, private ranges first; only the bound
  address if bound to one; empty if bound to loopback). The Host lobby shows them.
- Extra CLI flags: `--port`, `--discovery-port`, `--http-port`, `--no-discovery`, `--no-http`,
  `--replays`, `--no-replays`, `--stats`, `--autostart N`, `--reconnect-grace SECS`,
  `--netsim lat,jitter,loss,dup`.


## 8. Client (bg-client)
- Screens: main menu, server browser (discovery + manual IP), host game, lobby
  (players, ready, chat, host settings), in-game HUD, round results, match results,
  spectator/projector mode, replay viewer, settings (video, audio, controls).
- Whole map always visible, scaled to fit the window. Integer scaling preferred (setting).
- 3/4 view: tiles 32×32 logical px. Characters 32×48 anchored at feet. Draw rows top to bottom.
- Input: keyboard (two default layouts: WASD+Space/LShift, arrows+RCtrl/RShift)
  and gamepads via gilrs. Rebindable. Each local player is bound to one device.
- Missing asset files never crash the client: a generated placeholder is used instead.
- Settings offer as many skins as the manifest's `skins` list has.

## 9. Testing invariants
- bg-sim: unit tests per mechanic; determinism test (same config + inputs → same
  checksums, also across a serialize/deserialize roundtrip mid-match); proptest of
  random input streams that asserts no panics and that invariants hold
  (players never inside hard blocks, counts within caps).
- bg-proto: roundtrip tests for every message; framing fuzz (garbage must not panic).
- bg-server/bg-client-core: loopback integration tests with `netsim` impairment
  (latency, jitter, loss, duplication, reordering).
- Soak: `bomberguy-bots --server 127.0.0.1 --clients 20 --minutes N --start-match
  --admin-password X [--netsim lat,jitter,loss,dup] [--round-secs S] [--rounds-to-win N]
  [--locals-per-client L] [--threads T]` runs bot clients over the network (worker
  threads, one poll loop each) and reports every 10 s: connected clients, matches/rounds, desyncs
  (must be 0; exit code 1 otherwise), resyncs, lead (mean/max/max error vs target),
  prediction ticks (sampled every report and after every poll), largest confirmed
  backlog, dropped datagrams, late inputs, disconnects and bot decide() timing. Use
  release builds for 20 clients; on a 2-core machine CPU contention alone (other builds)
  inflates RTT, lead and prediction through scheduling delays in the netsim and I/O
  threads. Server tick
  jitter is measured on the server side (bg-server tests).
- Bot AI: `bg_bot::harness::run_offline_match` plays bot-only matches without network
  (tests: suicide rate, Hard vs Easy, 20-bot decide() budget < 1 ms p99).
- CI runs fmt, clippy (`-D warnings`), and tests on Linux. Release builds run on tags.
