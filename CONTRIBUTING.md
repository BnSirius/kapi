# Contributing

Thanks for looking at kapi. Issues and pull requests are welcome, in English or Turkish.

## Before you start

- For a bug, open an issue with the steps to reproduce, what you expected and what happened. Leave out real
  personal data, tokens and vault files; synthetic examples are enough.
- For a larger change or a new source, open an issue first so we can agree on the shape before you write
  the code.
- Security problems go through [SECURITY.md](SECURITY.md), not public issues.

## Building and checking

Set up `vendor/` once as described in the [README](README.md#install), then:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
for f in panel/tests/*.mjs; do node "$f"; done
```

CI runs the same checks plus `cargo deny check`. A pull request should keep all of them green.

## Rules for changes

- Tests and fixtures use synthetic data only. Never commit real listening history, account names, API keys,
  tokens or vault files, and never point tests at real accounts or a running personal kapi.
- Keep secrets out of logs, exports and error messages.
- New API fields or endpoints update `spec/openapi/kapi.json` and the panel or app mock data that mirrors it.
- One topic per pull request, with a short description of what changed and why.

## Using AI tools

kapi itself is developed entirely with AI coding agents (see "Built with AI" in the README), so AI-assisted
contributions are welcome. Please say in the pull request which tools you used and what you reviewed or tested
yourself. Passing checks and agent reviews are not a substitute for that.

## License

By contributing you agree that your contribution is licensed under AGPL-3.0-or-later, the license of this
project.
