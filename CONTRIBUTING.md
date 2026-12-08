# Contributing to Stroma

Thank you for helping. Stroma is young: open an issue before a large change, so that we agree on the shape first.

## Before a pull request

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace         # the store's and the model's tests need Postgres and OpenFGA: see .github/workflows/ci.yml
python3 ci/check-deps.py       # the direction of dependencies between crates
bash ci/check-ns.sh            # the event namespace is written in one place only
bash ci/npm-test.sh            # the TypeScript packages and examples
```

The CI runs the same checks. The integration bench (`bench/`) runs Stroma with Synapse, MAS and OpenFGA; it is not
required for a pull request.

## Rules of the code

- One write path: every action, built-in or a capability's, goes through `stroma-actions` ([architecture](docs/architecture.md)).
- Postgres is the source of truth; Matrix is a projection.
- Never assume an account, room or server is local: full Matrix IDs everywhere.
- Code, identifiers, commit messages and documentation in English. Document what changes for users in `docs/` and
  `CHANGELOG.md`.

## License

By contributing, you agree that your contribution is licensed like the files it touches: the daemon and crates under
AGPL-3.0-or-later ([LICENSE-AGPL](LICENSE-AGPL)), the TypeScript SDKs, schemas and protocol definitions under
Apache-2.0 ([LICENSE-APACHE](LICENSE-APACHE)).

Security issues: [SECURITY.md](SECURITY.md), never a public issue.
