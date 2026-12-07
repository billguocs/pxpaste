# Build and validation

- Run compilation, tests, Clippy, and installer packaging in GitHub Actions.
- Do not run local compilation or packaging commands, including `cargo build`,
  `cargo check`, `cargo test`, and `cargo clippy`, unless the user explicitly asks.
- Local source inspection, editing, formatting, and Git operations are allowed.
- Push changes and check the relevant GitHub Actions run. Report pending or
  failed runs accurately; do not describe an unfinished run as passing.
