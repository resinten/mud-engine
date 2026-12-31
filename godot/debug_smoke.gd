extends SceneTree

var world = MudEngine.new()
var received = false

func _initialize():
    world.apply_facts([["Player", "tom"]], [])
    var session = world.call("start_debug")
    print("SESSION ", session)

func _process(_delta):
    var changes = world.call("poll_debug")
    if not changes.is_empty():
        var delta = JSON.parse_string(changes)
        if delta.added.size() == 3 and world.contains("CanPlay", ["maya"]):
            received = true
    if received and JSON.parse_string(world.execute("?Finished()")).rows == [{}]:
        world.call("stop_debug")
        print("Live edits passed")
        quit(0)
    return false
