extends Control

const World = preload("res://rules.gd")
const Harbor = preload("res://harbor.gd")
const CREAM = Color("fff1d2")
const MUTED = Color("a8b9d1")
const GOLD = Color("ffcf72")
const MINT = Color("7be2c6")
const NAMES = {"key":"Brass key", "chest":"Sea chest", "beacon":"Beacon"}
const AREAS = {"key":Rect2(120,357,180,156), "chest":Rect2(477,278,216,235), "beacon":Rect2(832,91,163,282)}
const STORIES = {
    "take":"The key is warm from the sun. Try the sea chest.",
    "unlock":"The lock clicks. The lid is free.",
    "open":"A bottle of lamp oil glints inside.",
    "take oil":"Enough for one night. The beacon is waiting.",
    "light":"The coast is bright again. Signal the ferry.",
    "signal":"The ferry answers with two whistles. Everyone is home.",
}
var world := World.new()
var harbor := Harbor.new()
var artwork := TextureRect.new()
var markers := {}
var menu := HBoxContainer.new()
var selected := ""
var heading: Label
var story: Label
var bag: Label
var goal: Label
var hint: Label
var debugging := false

func label_at(text: String, rect: Rect2, size_px: int, tint: Color) -> Label:
    var l := Label.new()
    l.text = text
    l.position = rect.position
    l.size = rect.size
    l.vertical_alignment = VERTICAL_ALIGNMENT_CENTER
    l.add_theme_font_size_override("font_size",size_px)
    l.add_theme_color_override("font_color",tint)
    l.mouse_filter = Control.MOUSE_FILTER_IGNORE
    add_child(l)
    return l

func style(fill: Color, edge: Color) -> StyleBoxFlat:
    var s := StyleBoxFlat.new()
    s.bg_color = fill
    s.border_color = edge
    s.set_border_width_all(1)
    s.set_corner_radius_all(7)
    s.content_margin_left = 16
    s.content_margin_right = 16
    return s

func button(text: String, primary := false) -> Button:
    var b := Button.new()
    b.text = text
    b.mouse_default_cursor_shape = Control.CURSOR_POINTING_HAND
    b.add_theme_font_size_override("font_size",17)
    b.add_theme_stylebox_override("normal",style(GOLD if primary else Color("19283d"),GOLD if primary else Color("41506a")))
    for state in ["hover","pressed","focus"]:
        b.add_theme_stylebox_override(state,style(MINT,CREAM))
        b.add_theme_color_override("font_"+state+"_color",Color("102136"))
    b.add_theme_color_override("font_color",Color("102136") if primary else CREAM)
    return b

func _ready():
    artwork.position = Vector2(0,72)
    artwork.size = Vector2(1152,474)
    artwork.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
    artwork.mouse_filter = Control.MOUSE_FILTER_IGNORE
    add_child(artwork)
    label_at("LAST LIGHT",Rect2(36,0,220,72),29,GOLD)
    goal = label_at("Guide the ferry home before nightfall.",Rect2(259,0,600,72),18,CREAM)
    var reset := button("Restart")
    reset.position = Vector2(1013,15)
    reset.size = Vector2(104,42)
    reset.pressed.connect(func(): get_tree().reload_current_scene())
    add_child(reset)
    for item in NAMES:
        var hit := Button.new()
        hit.flat = true
        hit.position = AREAS[item].position
        hit.size = AREAS[item].size
        hit.mouse_default_cursor_shape = Control.CURSOR_POINTING_HAND
        for state in ["normal","hover","focus","pressed","hover_pressed"]:
            hit.add_theme_stylebox_override(state,StyleBoxEmpty.new())
        var tag := label_at(NAMES[item],Rect2(hit.position,Vector2(hit.size.x,32)),15,CREAM)
        tag.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
        tag.position.y = hit.position.y + (hit.size.y-32 if item=="beacon" else 0)
        markers[item] = [hit,tag]
        hit.mouse_entered.connect(select_item.bind(item))
        hit.focus_entered.connect(select_item.bind(item))
        hit.pressed.connect(select_item.bind(item))
        add_child(hit)
    heading = label_at("Hover over an item",Rect2(36,566,600,42),28,CREAM)
    story = label_at("Select a command below to interact with the harbor.",Rect2(36,609,1000,30),18,MUTED)
    bag = label_at("",Rect2(655,566,460,42),17,MINT)
    bag.horizontal_alignment = HORIZONTAL_ALIGNMENT_RIGHT
    menu.position = Vector2(36,653)
    menu.size = Vector2(0,45)
    menu.add_theme_constant_override("separation",12)
    add_child(menu)
    hint = label_at("Hover or click an item   /   1–9  Choose",Rect2(798,652,344,46),16,MUTED)
    if OS.is_debug_build() and "--mud-debug" in OS.get_cmdline_user_args() and world.engine.has_method("start_debug"):
        print("Local MUD session ",world.engine.call("start_debug"))
        debugging = true
    refresh()
    select_item("chest")
    story.text = "A locked chest, a dark beacon and a ferry running out of daylight."

func _process(_delta):
    if debugging:
        var delta: String = world.engine.call("poll_debug")
        if not delta.is_empty():
            refresh()
            select_item(selected)

func exists(pattern: String) -> bool:
    return world.engine.exists(pattern) == true

func refresh():
    var loose := exists('Loose("key")')
    markers.key[0].visible = loose
    markers.key[1].visible = loose
    var won := exists('Won("keeper")')
    artwork.texture = ImageTexture.create_from_image(harbor.paint(loose,exists('Locked("chest")'),exists('Open("chest")'),exists('Inside("chest","oil")'),exists('Lit("beacon")'),won))
    var inventory := PackedStringArray()
    for row in world.query('Has("keeper",item)'):
        inventory.append(row.item.capitalize())
    bag.text = "PACK    /    " + ("Empty" if inventory.is_empty() else "   +   ".join(inventory))
    goal.text = "Ferry safely home   /   Watch complete" if won else "Guide the ferry home before nightfall."
    if not loose and selected=="key":
        selected = "chest"

func description(item: String) -> String:
    match item:
        "key": return "A brass key with a wave engraved on its bow."
        "chest":
            if exists('Locked("chest")'): return "Locked. The keyhole is shaped like a wave."
            if exists('Unlocked("chest")'): return "The padlock hangs loose."
            return "A glass bottle rests inside." if exists('Inside("chest","oil")') else "Only a coil of old rope remains."
        "beacon":
            if exists('Won("keeper")'): return "The ferry is moored. The harbor is quiet."
            return "The light is steady. The ferry is waiting for a signal." if exists('Lit("beacon")') else "The lamp is dry. The keeper stored spare oil on the pier."
    return ""

# Keep the last hovered item selected while the pointer travels to the buttons.
func select_item(item: String):
    selected = item
    heading.text = NAMES[item]
    story.text = description(item)
    for id in markers:
        var tag: Label = markers[id][1]
        var active: bool = id==item
        tag.add_theme_stylebox_override("normal",style(Color("102039ee"),GOLD if active else Color("596579")))
        tag.add_theme_color_override("font_color",GOLD if active else CREAM)
    for child in menu.get_children():
        menu.remove_child(child)
        child.queue_free()
    var verbs := world.actions(item)
    # Keep a clear mouse path between each item and its actions.
    menu.position.x = {"key":36, "chest":444, "beacon":824}[item]
    hint.position.x = 798 if item=="key" else 36
    for verb in verbs:
        var action := button("%d   %s" % [menu.get_child_count()+1,verb.capitalize()],verb!="inspect")
        action.pressed.connect(act.bind(item,verb))
        menu.add_child(action)
    if verbs.is_empty():
        story.text = "No commands available."

func act(item: String,verb: String):
    var result := world.perform(item,verb)
    refresh()
    select_item(selected)
    if result.has("error"):
        story.text = result.error
    elif verb=="inspect":
        story.text = {
            "key":"A tiny inscription reads ‘Property of the lighthouse keeper’.",
            "chest":"Salt has eaten into the wood, but the brass bands still hold.",
            "beacon":"The keeper’s instructions say to light the lamp, then signal the ferry.",
        }[item]
    else:
        story.text = STORIES[verb]

func _unhandled_key_input(event: InputEvent):
    if event is InputEventKey and event.pressed and not event.echo:
        var index: int = event.keycode-KEY_1
        if index>=0 and index<menu.get_child_count():
            menu.get_child(index).pressed.emit()
