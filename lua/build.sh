#!/usr/bin/env bash
# Build and test relocatable Lua 5.4 and LuaJIT packages on Linux.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=$PWD
cargo build --release --locked --lib --no-default-features
out="$repo/target/lua"
mkdir -p "$out"
tmp=$(mktemp -d "$out/test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
for runtime in lua5.4 luajit; do
    dir="$out/$runtime"
    mkdir -p "$dir"
    cp target/release/libmud.so examples/love/main.lua lua/README.md "$dir/"
    read -ra flags <<< "$(pkg-config --cflags "$runtime")"
    # Resolve the Lua API in the host process, never load a second interpreter.
    "${CC:-cc}" -std=c11 -O2 -Wall -Wextra -Werror -shared -fPIC -I. "${flags[@]}" \
        lua/mud.c -L"$dir" -lmud -Wl,-rpath,'$ORIGIN' -o "$dir/resinten_mud.so"
    cp -R "$dir" "$tmp/"
    (cd "$tmp" && LUA_CPATH="./$runtime/?.so" "$runtime" "$repo/lua/test.lua" "$runtime.mud")
done
cd "$tmp"
LUA_CPATH='./luajit/?.so' luajit "$repo/lua/test.lua" lua5.4.mud read
LUA_CPATH='./lua5.4/?.so' lua5.4 "$repo/lua/test.lua" luajit.mud read
