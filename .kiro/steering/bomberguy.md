# Bomberguy project rules

Read `docs/ARCHITECTURE.md` before changing code. It is the contract between crates.

## Environment
- Use the rustup toolchain: `export PATH=$HOME/.cargo/bin:$PATH` before cargo commands.
  The system `/usr/bin/cargo` (1.85) is too old.
- The dev machine has 2 cores and 3 GB RAM, and several agents may build at once.
  Always build with `-j2`, build only your crate (`cargo test -p <crate>`), and never
  run release builds unless a task needs it.
- Agents working in git worktrees share `CARGO_TARGET_DIR=/home/msusta/repos/bomberguy-target`.
  Cargo serializes builds on that directory ("Blocking waiting for file lock" is normal; wait).
- There is no display. The client cannot be run interactively; test its logic with unit
  tests and keep rendering code thin.

## Invariants (do not break)
- bg-sim is deterministic: no floats, no HashMap/HashSet iteration, no I/O, no clock,
  randomness only from `World::rng`. See ARCHITECTURE §4.
- The server is the only authority; clients send inputs only.
- Public items marked "frozen" (bg-sim lib.rs types, bg-proto messages, the public API of
  bg-server, bg-client-core and bg-bot) may gain fields/variants/methods. Do not rename or
  remove them. If a change is unavoidable, note it prominently in your final report.
- Any change to bg-proto messages bumps `PROTOCOL_VERSION`.
- All gameplay numbers live in `bg_sim::Rules` and `assets/rules/default.toml` (kept equal by a test).
- Decoders never panic on untrusted network input. Validate lengths, slot indices and
  string lengths at the server boundary.

## Code style
- Rust 2024, `cargo fmt`, `cargo clippy -p <crate> --all-targets -- -D warnings` clean.
- `thiserror` for library errors, `anyhow` in binaries and at top-level glue.
- `log` macros for diagnostics; never print in libraries.
- Tests live next to the code (`#[cfg(test)]`) or in `crates/<crate>/tests/`.
- No new dependencies without a reason in the commit message. Prefer pure-Rust crates.
- Commit in small logical steps on your branch with clear messages. Do not push.
