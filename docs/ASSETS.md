# Asset specification

All client assets live in `assets/` and are looked up through `assets/manifest.toml`.
A missing or broken file never crashes the client: it falls back to a generated
placeholder and logs a warning. Final art will be generated with GenAI tools later and
must follow this spec.

## Graphics
- Pixel art, nearest-neighbour scaling. Logical tile size: **32×32 px**.
- View: 3/4 top-down. Blocks are drawn 32×40 (8 px of "front face" overlapping the
  tile below). Draw order: row by row, top to bottom; within a row: floor, flames,
  powerups, bombs, blocks, players.
- PNG with alpha, sRGB.

| Sheet | File | Layout |
|---|---|---|
| Tiles | `gfx/tiles.png` | 32×40 cells: floor, floor-alt, hard, soft, soft-breaking (4 frames), sudden-death block |
| Bomb | `gfx/bomb.png` | 32×32 cells: normal (4-frame pulse), remote (4), pierce (4) |
| Flames | `gfx/flames.png` | 32×32 cells, 4 frames each: center, horizontal, vertical, end up/down/left/right |
| Powerups | `gfx/powerups.png` | 32×32 cells, one per `PowerupKind` in enum order, 2-frame blink |
| Players | `gfx/players/<skin>.png` | 32×48 cells. Rows: down, up, left, right. Columns: idle, walk1..walk4, place-bomb, carry, stunned, die1..die4, victory1..2 |
| Ghost cart | `gfx/ghost.png` | 32×32, 4 directions × 2 frames |
| UI | `gfx/ui/*.png` | free-form, referenced by name |
| Font | `fonts/main.ttf` | any OFL/CC0 TTF |

Player skins are tinted at runtime by the player's palette color: pixels in the
sheet's magenta key range (hue 300° ± 10°, any brightness) are recolored to the
player's hue with the same brightness, so one sheet serves
every color.

## Audio
- `sfx/*.ogg` (or `.wav`), mono, 44.1 kHz. Named slots: `bomb_place`, `bomb_explode`,
  `bomb_kick`, `bomb_throw`, `bomb_bounce`, `powerup`, `skull`, `death`, `ghost`,
  `block_fall`, `round_start`, `round_win`, `match_win`, `countdown`, `ui_move`, `ui_select`, `chat`.
- `music/*.ogg`, stereo, looped: `menu`, `battle1..n`, `sudden_death`, `victory`.

## Manifest
`assets/manifest.toml` maps logical names to files and frame layouts so artists can
change sheet sizes without code changes. The client agent defines its exact schema.
