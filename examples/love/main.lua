-- Place the matching native module and libmud beside this file.
package.cpath = love.filesystem.getSource() .. "/?." ..
    (love.system.getOS() == "Windows" and "dll" or "so") .. ";" .. package.cpath
local mud = require("resinten_mud")
local world, actions
local held = false

function love.load()
    world = mud.new()
    world:apply{
        'Item("Chest")', 'Item("Key")',
        'CanUse(i,"Inspect") :- Item(i)',
        'CanUse("Chest","Unlock") :- Has("tom","Key")'
    }
    actions = world:prepare("CanUse(item,action)", {"item"})
end

function love.keypressed(key)
    if key ~= "space" then return end
    local fact = {"Has", "tom", "Key"}
    world:apply_facts(held and {remove={fact}} or {add={fact}})
    held = not held
end

function love.draw()
    love.graphics.print("Hover an item. Press Space to pick up or drop the key.", 40, 40)
    love.graphics.print(held and "Holding the key" or "Empty hands", 40, 70)
    local x, y = love.mouse.getPosition()
    for i, item in ipairs({"Chest", "Key"}) do
        local left = 40 + (i - 1) * 180
        love.graphics.rectangle("line", left, 120, 150, 80)
        love.graphics.print(item, left + 16, 150)
        if x >= left and x < left + 150 and y >= 120 and y < 200 then
            for j, row in ipairs(actions:query_many{{item}}[1]) do
                love.graphics.print(row[1], left, 210 + 24 * j)
            end
        end
    end
end

function love.quit()
    actions:close()
    world:close()
end
