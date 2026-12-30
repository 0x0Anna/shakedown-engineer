# Contributing

Issues, bug reports and pull requests are welcome. APIs and architecture can still
change.

## Before you start

- Read [`PROJECT_PLAN.md`](./PROJECT_PLAN.md) for scope, priorities and architecture
  rules, and [`docs/FORMATS.md`](./docs/FORMATS.md) for file layouts.
- Open an issue before starting a new feature, crate or format parser, or anything
  that conflicts with the plan.
- For a new parser under `crates/sde-formats/`, follow
  [`.claude/skills/add-format-parser/SKILL.md`](./.claude/skills/add-format-parser/SKILL.md),
  with or without Claude Code.

## Rules

- Only `sde-app` may depend on Slint. Format crates may not depend on any crate above
  them. See "Modularity" in the plan.
- Shape a telemetry parser's output like `sde-motec`'s `LdFile` and `LdChannel`, which
  `sde-core` builds its `Session` from.
- Credit code or documentation you build on in `THIRD_PARTY_NOTICES.md`, with its licence
  text if you port code. Check that the licence allows it first.
- New parsers need a fixture and an integration test; see
  `crates/sde-formats/motec/tests/`. Use synthetic data if real data can't be
  redistributed.
- Update the status table in `PROJECT_PLAN.md` when your change affects it.

## Before opening a pull request

CI runs these on Windows and Linux; all must be clean:

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all -- --check
```

CI also checks the licences of new dependencies with `scripts/crate_licenses.py`. If it refuses
one, make sure that its terms can be met before adding it to the script's list.

`--locked` fails if `Cargo.lock` does not match the `Cargo.toml` files. After changing a
dependency, run `cargo check` once without it and commit the updated `Cargo.lock`.

This project follows the [Code of Conduct](./CODE_OF_CONDUCT.md).
