local mud = require("resinten_mud")
local any = mud.ANY
local path, mode = assert(arg[1]), arg[2]
local function fails(f)
    local ok, err = pcall(f)
    assert(not ok and type(err) == "string", "expected failure")
end

local w = mud.new(2)
assert(w:threads() == 2 and not w:in_transaction())
local t = "a\0猫🚪"
local lo, hi = mud.int64("-9223372036854775808"), mud.int64("9223372036854775807")
assert(tostring(lo) == "-9223372036854775808" and tostring(hi) == "9223372036854775807")
fails(function() mud.int64("9223372036854775808") end)
fails(function() mud.int64("123\0") end)
fails(function() mud.new(0) end)
if jit then
    fails(function() w:contains("X", 9007199254740992) end)
end

local function verify_loaded(engine)
    assert(engine:contains("Watch", t, lo, hi))
    assert(not engine:contains("Watch", t, tostring(lo), hi))
    assert(engine:contains("Out", t, hi))
    local rows, cols = engine:query("Watch(a,b,c)")
    assert(#rows == 1 and cols[2] == "b" and rows[1][1] == t)
    assert(rows[1][2] == lo and rows[1][3] == hi)
    assert(engine:contains("Watch", t, rows[1][2], rows[1][3]))
end

if mode == "read" then
    assert(mud.verify(path))
    w:load(path)
    verify_loaded(w)
    w:close()
    print("checkpoint exchange passed", _VERSION)
    return
end

w:create_index("Watch", {1, 2})
fails(function() w:create_index("Watch", {0}) end)
w:apply{'Out(t,v) :- Watch(t,x,v), Enabled(t,v)', 'Player("tom")'}
assert(w:exists('Player("tom")'))
assert(not w:exists('Player("alice")'))
fails(function() w:apply{'Player("alice")', "commit"} end)
assert(not w:contains("Player", "alice") and not w:in_transaction())
w:subscribe{"Out"}
local watch = {"Watch", t, lo, hi}
local enabled = {"Enabled", t, hi}
local d = w:apply_facts{add={watch, enabled, watch}}
assert(#d.added == 1 and #d.removed == 0)
assert(d.added[1][1] == "Out" and d.added[1][2] == t and d.added[1][3] == hi)
local same = w:apply_facts{remove={watch}, add={watch}}
assert(#same.added == 0 and #same.removed == 0)
local keys = {{t, lo}, {"missing", 1}, {t, lo}}
local hits = w:contains_many("Out", {{t, hi}, {t, lo}, {t, hi}})
assert(#hits == 3 and hits[1] and not hits[2] and hits[3])
local projected = w:query_many("Watch", {
    {any, lo, any}, {"missing", 1, any}, {t, lo, hi}, {t, lo, any}
})
assert(#projected == 4 and projected[1][1][1] == t and projected[1][1][2] == hi)
assert(#projected[2] == 0 and #projected[3] == 1 and #projected[3][1] == 0)
assert(projected[4][1][1] == hi)
assert(#w:query_many("Watch", {}) == 0 and #w:contains_many("Watch", {}) == 0)

local plan, columns = w:prepare("Watch(t,x,v), Enabled(t,v)", {"t","x"})
local matches = plan:query_many(keys)
assert(#columns == 1 and columns[1] == "v")
assert(matches[1][1][1] == hi and #matches[2] == 0 and matches[3][1][1] == hi)
w:save(path)
assert(mud.verify(path))
assert(w:apply_facts{remove={watch}}.removed[1][3] == hi)
assert(#plan:query_many(keys)[1] == 0)
assert(matches[1][1][1] == hi and d.added[1][3] == hi)
w:load(path)
verify_loaded(w)
assert(plan:query_many(keys)[3][1][1] == hi)

for _, invalid in ipairs({1.25, math.huge, false, {}, any, "\255"}) do
    fails(function() w:apply_facts{remove={watch}, add={{"Bad", invalid}}} end)
    assert(w:contains("Out", t, hi))
end
fails(function() w:apply_facts{adds={watch}} end)
fails(function() w:apply_facts{add={watch, [3]=watch}} end)
fails(function() w:query_many("Watch", {{t,nil,any}}) end)
fails(function() w:contains("Watch", any) end)
fails(function() w:prepare("???", {}) end)
fails(function() w:execute_json("begin\0") end)
assert(w:execute_json("tables Out"):find("Out"))
w:execute_json("begin")
assert(w:in_transaction())
fails(function() w:apply_facts{remove={watch}} end)
assert(w:in_transaction())
w:execute_json("rollback")
w:subscribe{}
assert(#w:apply_facts{remove={watch}}.removed == 0)
assert(not w:contains("Out", t, hi))
w:subscribe_all()
assert(#w:apply_facts{add={watch}}.added == 2)
plan:close()
plan:close()
fails(function() plan:query_many(keys) end)
local orphan = w:prepare("Watch(t,x,v)", {"t","x"})
w:close()
w:close()
fails(function() orphan:query_many(keys) end)
fails(function() w:query("X(x)") end)
orphan:close()

local function retain()
    local temp = mud.new()
    temp:apply{'Player("tom")'}
    return temp:prepare("Player(name)")
end
local retained = retain()
collectgarbage()
assert(retained:query_many{{}}[1][1][1] == "tom")
retained:close()
if _VERSION == "Lua 5.4" then
    assert(load("local w <close> = require('resinten_mud').new()"))()
end
print("MUD Lua tests passed", _VERSION, jit and jit.version or "")
