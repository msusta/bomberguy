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
change sheet sizes without code changes. The repository copy documents every default;
`bomberguy --generate-placeholders <dir>` writes a complete placeholder asset set (PNG
sheets, WAV sounds, matching manifest) that shows the expected layout.

Lookup: `--assets <dir>`, else `$BOMBERGUY_ASSETS`, else `<exe dir>/assets`, else
`./assets` (the first one that contains `manifest.toml`, else the first that exists).

Every key is optional. A missing manifest, a missing key or an invalid value falls back
to the built-in default. A missing, unreadable or too small sheet (smaller than
`columns x cell` by the rows its anims need) is replaced by a generated placeholder. A
missing sound gets a synthesized beep. Missing music is silent. Unknown keys inside a
sheet table are an error, and the whole manifest then falls back to defaults (logged).

```toml
skins = ["classic", "robot", "ninja", "chef"]   # PlayerSetup::skin -> gfx/players/<name>.png
font = "fonts/main.ttf"                          # optional TTF, else macroquad's default font

[tiles]                     # one table per sheet: tiles, bomb, flames, powerups, ghost, players
file = "gfx/tiles.png"      # for [players]: the directory that holds <skin>.png
cell = [32, 40]             # cell size in px. Drawn at 32 px tile width (64-wide cells = 2x art)
columns = 9                 # cells per row
directional = false         # true: one row per direction (down, up, left, right) and
                            #       anim `start` is a column
anims.soft_breaking = { start = 4, frames = 4, fps = 0 }  # start = row-major cell index
                            # frames defaults to 1; fps 0 = timing chosen by the game

[sounds]                    # slot -> file; a missing .ogg also tries the same name .wav
bomb_place = "sfx/bomb_place.ogg"

[music]                     # slot -> list of files (battle picks one per match)
battle = ["music/battle1.ogg", "music/battle2.ogg"]
```

Anim names the client looks up:

| Sheet | Anims |
|---|---|
| tiles | `floor`, `floor_alt` (checkerboard), `hard`, `soft`, `soft_breaking`, `sudden_death` |
| bomb | `normal`, `remote`, `pierce` (pulse; faster in the last second) |
| flames | `center`, `horizontal`, `vertical`, `end_up`, `end_down`, `end_left`, `end_right` (frames play over the flame lifetime) |
| powerups | `bomb_up`, `fire_up`, `speed_up`, `kick`, `punch`, `glove`, `remote`, `line_bomb`, `pierce`, `full_fire`, `skull` |
| ghost | `ride` (directional) |
| players | `idle`, `walk`, `place_bomb`, `carry`, `stunned`, `die` (one-shot), `victory` (directional) |

Rendering notes:
- Floors are drawn for the whole map first. After that, row by row: flames, powerups,
  bombs, blocks, players. This keeps the 8 px block front faces from being covered by
  the next row's floor. Airborne bombs, ghosts and falling blocks are drawn last.
- Player cells are anchored with the feet 12 px below the tile center (the cell top is
  36 px above the center). Bombs and ghosts are centered on their position.
- The client tints player sheets per player color at load time (magenta key, see
  above). Keep non-tintable pixels out of the 290°..310° hue range, or below 25%
  saturation.
