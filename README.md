# Alsvith

Alsvith is an AI harness for your terminal that you configure with Lua. You choose the model, decide what it can read or change, and assemble agents, skills, and tools into profiles.

Alsvith is in early development. Commands and settings can change without notice.

## Build

Alsvith is tested on x86-64 Ubuntu 24.04. Install Rustup and the [build tools](docs/get-started/install.md#set-up-the-build-tools), then run these commands.

```sh
git clone https://github.com/pitchaya-s/alsvith.git
cd alsvith
rustup toolchain install
cargo install --locked --path crates/alsvith
alsvth
```

[User manual](docs/index.md) · [Contributing](CONTRIBUTING.md) · [Architecture](ARCHITECTURE.md) · [Report a vulnerability](SECURITY.md) · [MIT license](LICENSE)
