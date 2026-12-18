extends SceneTree

func _initialize():
    var world = MudEngine.new()
    for method in ["start_debug", "poll_debug", "stop_debug"]:
        if world.has_method(method):
            push_error("Debug API present in shipping extension")
            quit(1)
            return
    world.execute("begin")
    world.execute("CanPlay(p) :- Player(p)")
    world.execute('Player("tom")')
    var delta = JSON.parse_string(world.execute("commit"))
    var query = JSON.parse_string(world.execute("?CanPlay(name)"))
    if delta.added.size() != 2 or query.rows != [{"name": "tom"}]:
        quit(1)
        return
    var path = ProjectSettings.globalize_path("user://smoke-%s.mud" % OS.get_process_id())
    var file = JSON.stringify(path)
    var restored = MudEngine.new()
    var saved = JSON.parse_string(world.execute("save " + file))
    var loaded = JSON.parse_string(restored.execute("load " + file))
    if not saved.get("ok", false) or not loaded.get("ok", false):
        quit(1)
        return
    DirAccess.remove_absolute(path)
    var removal = JSON.parse_string(restored.execute('-Player("tom")'))
    if removal.removed.size() != 2:
        quit(1)
        return
    print("MUD smoke test passed")
    quit(0)
