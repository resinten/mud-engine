-- From the repository root after build.sh. CPU milliseconds, one worker.
local mud = require("resinten_mud")
local world = mud.new()
world:subscribe{}
for _, name in ipairs{"Watch","Owner","Ready","Enabled","Hit","Out"} do
    world:create_index(name, {1,2})
end
world:apply{
    "Hit(t,x) :- Watch(t,x,v), Enabled(t,v)",
    "Out(t,x) :- Hit(t,x), Ready(t,x), Owner(t,x)"
}
local facts, keys, patterns, owners = {}, {}, {}, {}
for i = 0, 15 do
    local t = "tenant-" .. i
    for v = 0, 255 do facts[#facts+1] = {"Enabled",t,v} end
    for x = 0, 1023 do
        facts[#facts+1] = {"Owner",t,x}
        facts[#facts+1] = {"Ready",t,x}
        for j = 0, 3 do facts[#facts+1] = {"Watch",t,x,x%64+64*j} end
        if x < 64 then
            owners[#owners+1] = {"Owner",t,x}
            for k = x, x+1024, 1024 do
                keys[#keys+1] = {t,k}
                patterns[#patterns+1] = {t,k,mud.ANY}
            end
        end
    end
end
assert(#facts == 102400 and #keys == 2048)
local start = os.clock()
local delta = world:apply_facts{add=facts}
print("ingest ms", (os.clock() - start)*1000)
assert(#delta.added == 0 and #world:query("Out(t,x)") == 16384)

local function measure(label, fn, check)
    local times = {}
    for i = -5, 11 do
        local before = os.clock()
        local a, b = fn()
        local elapsed = (os.clock() - before)*1000
        check(a,b)
        if i > 0 then times[i] = elapsed end
    end
    table.sort(times)
    print(label .. " ms", times[6])
end

local function hits(results)
    assert(#results == #keys)
    for i = 1, #keys do assert(results[i] == (i%2 == 1)) end
end

local function groups(rows)
    assert(#rows == #keys)
    for i = 1, #keys, 2 do
        assert(#rows[i] == 4 and #rows[i+1] == 0)
        local seen = {}
        for _, row in ipairs(rows[i]) do seen[row[1]] = true end
        for j = 0, 3 do assert(seen[keys[i][2]+64*j]) end
    end
end

measure("point", function()
    local result = {}
    for i,k in ipairs(keys) do result[i] = world:contains("Out",k[1],k[2]) end
    return result
end, hits)
local function bulk() return world:contains_many("Out",keys) end
measure("bulk", bulk, hits)
measure("project", function() return world:query_many("Watch",patterns) end, groups)
local q = world:prepare("Watch(t,x,v), Enabled(t,v)", {"t","x"})
measure("prepared", function() return q:query_many(keys) end, groups)
for _, visible in ipairs{false,true} do
    if visible then world:subscribe{"Out"} end
    measure(visible and "visible" or "hidden", function()
        local removed = world:apply_facts{remove=owners}
        return removed, world:apply_facts{add=owners}
    end, function(lost,gained)
        local n = visible and 1024 or 0
        assert(#lost.removed == n and #gained.added == n)
        assert(#lost.added == 0 and #gained.removed == 0)
        assert(world:contains("Out","tenant-0",0))
    end)
end
q:close()

-- Narrow FFI experiment. Load the same checkpoint into a second world.
-- Repack Lua inputs on every call and copy hits back to a Lua array.
if jit then
    local ffi = require("ffi")
    local file = assert(io.open("mud.h"))
    local header = file:read("*a")
    file:close()
    local declarations = header:match("typedef struct MudEngine.*"):gsub("#ifdef.-#endif","")
    ffi.cdef((declarations:gsub("#define.-\n","")))
    local lib = ffi.load("./target/lua/luajit/libmud.so")
    assert(lib.mud_abi_version() == 1)
    local engine = ffi.gc(lib.mud_new(), lib.mud_free)
    local result = ffi.gc(lib.mud_result_new(), lib.mud_result_free)
    local function str(s) return ffi.new("MudStr",s,#s) end
    local path = os.tmpname()
    assert(os.remove(path)) -- save validates any existing checkpoint before replacing it
    world:save(path)
    assert(lib.mud_load(engine, str(path), result).error.len == 0)
    os.remove(path)
    local rows = ffi.new("MudRow[?]", #keys)
    local cells = ffi.new("MudValue[?]", 2*#keys)
    local name = str("Out")
    local function pack()
        for i,key in ipairs(keys) do
            local j = (i-1)*2
            cells[j].kind = 2
            cells[j].text = str(key[1])
            cells[j+1].kind = 1
            cells[j+1].integer = key[2]
            rows[i-1].values = cells+j
            rows[i-1].len = 2
        end
    end
    local function probe()
        local v = lib.mud_contains_many(engine, name, rows, #keys, result)
        assert(v.error.len == 0 and v.hit_count == #keys)
        local values = {}
        for i = 1, #keys do values[i] = v.hits[i-1] ~= 0 end
        return values
    end
    measure("FFI repacked", function() pack() return probe() end, hits)
    measure("FFI fixed keys", probe, hits)
    assert(cells[0].kind == 2) -- keep the backing array alive across the pointer reads
    measure("native bulk repeat", bulk, hits)
    lib.mud_result_free(ffi.gc(result, nil))
    lib.mud_free(ffi.gc(engine, nil))
end
world:close()
