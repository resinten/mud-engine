#!/usr/bin/env bash
# Exercise the bundled example inside LÖVE without a desktop or audio device.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d "$PWD/target/lua/love.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
cp target/lua/luajit/* "$tmp/"
cat > "$tmp/conf.lua" <<'LUA'
function love.conf(t)
    t.window = nil
    t.modules.audio = false
end
LUA
cat >> "$tmp/main.lua" <<'LUA'
local initialize = love.load
function love.load()
    initialize()
    local function check(count)
        local rows = actions:query_many{{"Chest"}}[1]
        assert(#rows == count and rows[1][1] == "Inspect")
        if count == 2 then assert(rows[2][1] == "Unlock") end
    end
    check(1)
    love.keypressed("space")
    check(2)
    love.keypressed("space")
    check(1)
    print("LÖVE example passed")
    love.event.quit(0)
end
LUA
SDL_VIDEODRIVER=dummy timeout 20 "${LOVE:-love}" "$tmp"
