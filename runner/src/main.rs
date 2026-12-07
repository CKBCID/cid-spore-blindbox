//! Thin Cinnabar deploy CLI entry for this workspace.
//!
//! Forwards to [`ckb_cinnabar::dispatch`] so `cargo deploy` / `migrate` /
//! `consume` / `list` (see `.cargo/config.toml`) can publish the Process
//! binary from `build/release/` and write records under `deployment/`.
//!
//! This binary is an optional workspace member: it is not built by plain
//! `cargo check` / `test`. Live send still requires a wallet or
//! `--privkey-env`; this repository does not commit keys or broadcast in CI.

fn main() {
    ckb_cinnabar::dispatch();
}
