extends SceneTree

func _initialize():
    var world = MudEngine.new()
    world.execute("begin")
    world.execute("CanPlay(p) :- Player(p)")
    world.execute('Player("tom")')
    var delta = JSON.parse_string(world.execute("commit"))
    var query = JSON.parse_string(world.execute("?CanPlay(name)"))
    if delta.added.size() != 2 or query.rows != [{"name": "tom"}]:
        quit(1)
        return
    print("MUD smoke test passed")
    quit(0)
