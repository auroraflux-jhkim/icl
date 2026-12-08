# Contributing to `icl`

Contributions are welcome. Please keep changes focused, well-tested, and aligned with the project's scope as a lightweight iCloud CalDAV CLI.

## Development Setup

Ensure you have the minimum supported Rust toolchain (see `rust-version` in `Cargo.toml`) with `rustfmt` and `clippy` installed.

```bash
cargo build
cargo test
```

## Checks Before Opening a Pull Request

Run all checks locally before submitting:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo deny check
```

(`cargo-deny` is optional locally if not installed, and is also enforced in CI.)

## Pull Request Expectations

- Open an issue first for larger changes or new features so the design can be discussed.
- Keep pull requests small and focused on one change.
- Add or update unit tests for new behavior or bug fixes (avoid tests that require live iCloud credentials or network access).
- Update `README.md` and `CHANGELOG.md` if CLI flags, environment variables, or user-visible behavior change.
- Never commit credentials, app-specific passwords, or personal calendar data.

## License

By contributing, you agree that your contributions will be licensed under the MIT License (see [LICENSE](LICENSE)).
