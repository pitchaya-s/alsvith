# Contributing

Use a Linux checkout with Rustup, a C and C++ toolchain, CMake, Python 3.12 with venv support, Bubblewrap, and strace. Add `python3-venv` and `strace` for the documentation and terminal checks on Ubuntu 24.04. [Install on Linux](docs/get-started/install.md)

[Architecture](ARCHITECTURE.md) describes the crates and the rules the code keeps. Read it before a change that crosses a crate or adds a module.

Keep changes focused and leave a way for another contributor to reproduce the behavior. A bug report is easiest to verify when it includes the command or terminal interaction, the expected result, and the observed result. Use the [security reporting instructions](SECURITY.md) for vulnerabilities.

Run the checks for the behavior you changed.

```sh
rustup toolchain install
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
```

The terminal tests drive the compiled executable in a PTY. They use disposable stores and local provider fixtures.

```sh
python3 -m venv .venv
.venv/bin/pip install pexpect==4.9.0 ptyprocess==0.7.0 pyte==0.8.2 wcwidth==0.9.5
.venv/bin/python crates/alsvith/tests/product_pty.py target/release/alsvth
.venv/bin/python crates/alsvith/tests/edit_fault_pty.py target/release/alsvth
```

When a change affects commands or shortcuts, update the relevant command page. Refresh the shipped Lua and tool contract pages after changing those definitions.

```sh
.venv/bin/pip install -r requirements-docs.txt
.venv/bin/python scripts/generate_reference.py target/release/alsvth
.venv/bin/mkdocs build --strict
```
