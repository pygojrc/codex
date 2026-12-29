#!/usr/bin/env bash
# Build one Dot executable from pinned Codex sources. No runtime download.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
upstream=cfbdbdcc4a6308425c91e70d30fca332f1bdd530
v8=90a65f887a0c0f048f3784afbcb320b373c8a2e0
export RUSTUP_TOOLCHAIN=${RUSTUP_TOOLCHAIN:-1.101.0}
export CARGO_TARGET_DIR="$root/target/native"
export STABLE_GIT_COMMIT="$(git rev-parse HEAD)"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
# Upstream CI also increases the Rust test thread stack for TUI fixtures.
export RUST_MIN_STACK=${RUST_MIN_STACK:-16777216}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
mkdir -p target/release
if [[ ${GITHUB_ACTIONS:-} == true ]]; then
    work="$root/target/upstream"
    mkdir "$work"
else
    work=$(mktemp -d "$root/target/official.XXXXXXXX")
fi
trap 'rm -rf -- "$work"' EXIT
if ! git cat-file -e "$upstream^{commit}" 2>/dev/null; then
    git fetch --no-tags --depth=1 https://github.com/pygojrc/codex.git "$upstream"
fi
git archive "$upstream" | tar -xf - -C "$work"
cd "$work/codex-rs"
patch --batch --fuzz=0 -p1 <"$root/scripts/official.patch"
mkdir dot
cp -r "$root"/{Cargo.toml,src,docs} dot/

# Cargo resolves even unused workspace members. Supply just the pinned V8
# source for resolution, without the Chromium submodules used by Code Mode.
cache="$root/target/v8.git"
if [[ ! -d $cache ]]; then git init --bare -q "$cache"; fi
if ! git -C "$cache" cat-file -e "$v8^{commit}" 2>/dev/null; then
    git -C "$cache" fetch --depth=1 --no-tags https://github.com/openai-oss-forks/rusty_v8.git "$v8"
fi
mkdir -p vendor/v8
git -C "$cache" archive "$v8" | tar -xf - -C vendor/v8
echo '{"files":{},"package":null}' >vendor/v8/.cargo-checksum.json
cat >>.cargo/config.toml <<CONFIG

[source.rusty-v8]
git = "https://github.com/openai-oss-forks/rusty_v8.git"
rev = "$v8"
replace-with = "v8-source"
[source.v8-source]
directory = "vendor"
CONFIG
if [[ ${1:-} == prepare ]]; then
    cargo tree --locked -p dot --depth 1
    exit
fi
if [[ ${1:-} == test ]]; then
    cargo test --locked -p dot --bin dot
    cargo test --locked -p codex-tui --lib -- dot:: app::dots::
    exit
fi
# Keep the optimized release profile within Linux runner memory limits.
export CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_DEBUG=0
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=64 CARGO_PROFILE_RELEASE_OPT_LEVEL=2
cargo build --locked --release -p dot --bin dot
install -m755 "$CARGO_TARGET_DIR/release/dot" "$root/target/release/dot"
strip "$root/target/release/dot"
