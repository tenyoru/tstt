set shell := ["bash", "-cu"]
set quiet := true

# Recipes enter the pinned shell themselves; the dirty-tree warning is noise while working.
nix := "nix develop --option warn-dirty false --command"

default:
    just --list

# Enters the pinned development shell.
shell:
    nix develop

[positional-arguments]
build *args:
    {{ nix }} cargo build "$@"

# Runs tstt with the given arguments.
[positional-arguments]
run *args:
    {{ nix }} cargo run --quiet -- "$@"

# Builds the Nix package and links ~/.local/bin/tstt to it, where a key binding can run it,
# and its completions to where fish and bash look for a user's own.
# The link in ~/.local/share/tstt keeps the package from Nix's garbage collection.
install:
    install -d -m 700 "$HOME/.local/share/tstt"
    mkdir -p "$HOME/.local/bin" "$HOME/.local/share/fish/vendor_completions.d" "$HOME/.local/share/bash-completion/completions"
    nix build --option warn-dirty false --out-link "$HOME/.local/share/tstt/package"
    ln -sfn "$HOME/.local/share/tstt/package/bin/tstt" "$HOME/.local/bin/tstt"
    ln -sfn "$HOME/.local/share/tstt/package/share/fish/vendor_completions.d/tstt.fish" "$HOME/.local/share/fish/vendor_completions.d/tstt.fish"
    ln -sfn "$HOME/.local/share/tstt/package/share/bash-completion/completions/tstt.bash" "$HOME/.local/share/bash-completion/completions/tstt.bash"

[positional-arguments]
test *args:
    {{ nix }} cargo test "$@"

lint:
    {{ nix }} cargo clippy --all-targets -- -D warnings

fmt:
    {{ nix }} cargo fmt
    {{ nix }} nixfmt flake.nix shell.nix package.nix

fmt-check:
    {{ nix }} cargo fmt --check
    {{ nix }} nixfmt --check flake.nix shell.nix package.nix

# Dependency licenses, sources, and wildcard versions against deny.toml; errors only.
deny:
    {{ nix }} cargo deny --log-level error check licenses bans sources

# rust-version in Cargo.toml must name the major.minor of the shell's rustc.
toolchain-check:
    {{ nix }} sh -eu -c 'v=$(rustc --version | cut -d" " -f2 | cut -d. -f1,2); grep -qx "rust-version = \"$v\"" Cargo.toml'

# The gate: formatting, lints, every test, dependency licenses, and the toolchain pin.
check: fmt-check lint test deny toolchain-check
