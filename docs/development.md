# Developing hush

Building, testing and linting hush.

## Development

```sh
cargo test                    # unit tests and end-to-end tests against the built binary
cargo test --features gui     # also builds and tests hush-gui
cargo clippy --all-targets -- -D warnings
cargo clippy --all-targets --features gui -- -D warnings
cargo fmt --check
python setup/lint/ratchet --base origin/main  # no added code comments, and the module layering in setup/lint/rules/hush-layers.yml
python -m unittest discover -s setup/lint/tests
```

The lint needs [ast-grep](https://ast-grep.github.io) 0.51.1 on `PATH` (`pip install ast-grep-cli==0.51.1`); see [setup/lint/README.md](../setup/lint/README.md). `features.json` lists every command, and `cargo test` fails when a command or flag is missing from it.

The tests give every case its own vault in a temp folder and a fixed `HUSH_KEY`, so they never touch the real keychain or the real vault. `harness/` holds a slower acceptance suite, written for Windows, whose platform-neutral scenarios also run on Linux, and the Linux Secret Service check; see [harness/README.md](../harness/README.md).
