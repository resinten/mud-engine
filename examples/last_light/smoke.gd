extends SceneTree

var game

func _initialize():
    game = load("res://main.tscn").instantiate()
    root.add_child(game)
    run.call_deferred()

func hover(point: Vector2):
    var event := InputEventMouseMotion.new()
    event.position = point
    event.global_position = point
    root.push_input(event, true)
    await process_frame

func click_command(verb: String):
    for button in game.menu.get_children():
        if button.text.ends_with(verb.capitalize()):
            var target: Vector2 = button.get_global_rect().get_center()
            await hover(target)
            for down in [true,false]:
                var event := InputEventMouseButton.new()
                event.position = target
                event.global_position = target
                event.button_index = MOUSE_BUTTON_LEFT
                event.pressed = down
                root.push_input(event,true)
                await process_frame
            return
    push_error("Missing button: "+verb)
    quit(1)

func check(item: String, verbs: Array):
    var labels := []
    for b in game.menu.get_children():
        labels.append(b.text.substr(4).to_lower())
    if game.selected!=item or labels!=verbs or game.world.actions(item)!=verbs:
        push_error("Expected %s %s, got %s %s" % [item,verbs,game.selected,labels])
        quit(1)

func run():
    await process_frame
    await hover(Vector2(584,440))
    check("chest",["inspect"])
    if not game.world.perform("chest","unlock").has("error"):
        quit(1)
        return
    await hover(Vector2(201,465))
    check("key",["inspect","take"])
    await click_command("take")
    await hover(Vector2(583,420))
    check("chest",["inspect","unlock"])
    await click_command("unlock")
    check("chest",["inspect","open"])
    await click_command("open")
    check("chest",["inspect","take oil"])
    await click_command("take oil")
    check("chest",["inspect"])
    await hover(Vector2(920,205))
    check("beacon",["inspect","light"])
    await click_command("light")
    check("beacon",["inspect","signal"])
    await click_command("signal")
    check("beacon",["inspect"])
    if not game.exists('Won("keeper")'):
        quit(1)
        return
    print("Last Light mouse playthrough passed")
    quit()
