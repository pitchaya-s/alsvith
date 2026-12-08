# Install on Linux

The tested build target is x86-64 Ubuntu 24.04. Build Alsvith from a checkout of its repository.

## Set up the build tools

Alsvith builds its bundled SQLite and Lua dependencies during compilation. Install Rustup 1.28 or newer, then run these commands on Ubuntu from the checkout. The last command installs the Rust version that `rust-toolchain.toml` names. Bubblewrap enables contained workspace commands on supported hosts. [Install Rustup](https://www.rust-lang.org/tools/install)

```sh
sudo apt-get update
sudo apt-get install -y build-essential cmake pkg-config bubblewrap
rustup toolchain install
```

## Build and launch

From the checkout, build with the locked dependencies and check your installation.

```sh
cargo build --release --locked
./target/release/alsvth doctor
./target/release/alsvth
```

For an executable on your usual Cargo path, install it from the checkout.

```sh
cargo install --locked --path crates/alsvith
alsvth doctor
```

If your shell cannot find `alsvth`, check that Cargo's binary directory is on your `PATH`, or use `./target/release/alsvth` from the checkout.

## Add completions and manual pages

Alsvith prints a completion script for Bash, Zsh, Fish, Elvish, and PowerShell. Save it where your shell loads completions, then start a new shell.

```sh
mkdir -p ~/.local/share/bash-completion/completions ~/.config/fish/completions
alsvth completions bash > ~/.local/share/bash-completion/completions/alsvth
alsvth completions fish > ~/.config/fish/completions/alsvth.fish
```

For Zsh, write `alsvth completions zsh` to a file named `_alsvth` in a directory on your `fpath`. To read the commands with `man`, write a page for each one into a manual directory.

```sh
alsvth man --dir ~/.local/share/man/man1
man alsvth-sessions-export
```

Generate both again after you install a newer build. [Completions and manual pages](../commands/local.md#alsvth-completions-and-alsvth-man)

## Choose where Alsvith stores your data

The user configuration is `~/.alsvith/config.lua`. On Linux, the data directory is `$XDG_DATA_HOME/alsvith`, or `~/.local/share/alsvith` when that variable is unset. Use `--config FILE` and `--data-dir DIRECTORY` to select an independent setup.

Start `alsvth` to open the provider wizard. Use `cargo uninstall alsvith` to remove a Cargo-installed executable. Back up the sessions you want to keep with `alsvth store backup FILE` before removing their data directory. [Connect a provider](providers.md) · [Export conversations](../guides/conversations.md#export-and-import)
