extends RefCounted

# The engine owns both state and action availability. This is the only
# place that decides which commands a player can use.
const SETUP = [
    'Player("keeper")',
    'Item("key")',
    'Item("chest")',
    'Item("beacon")',
    'Loose("key")',
    'Locked("chest")',
    'Fits("key","chest")',
    'Inside("chest","oil")',
    'Needs("beacon","oil")',
    'Dark("beacon")',
    'CanDo(p,i,"inspect") :- Player(p), Item(i)',
    'CanDo(p,i,"take") :- Player(p), Loose(i)',
    'CanDo(p,i,"unlock") :- Has(p,k), Fits(k,i), Locked(i)',
    'CanDo(p,i,"open") :- Player(p), Unlocked(i)',
    'CanDo(p,i,"take oil") :- Player(p), Open(i), Inside(i,"oil")',
    'CanDo(p,i,"light") :- Has(p,f), Needs(i,f), Dark(i)',
    'CanDo(p,i,"signal") :- Player(p), Lit(i), Approaching("ferry")',
    'Approaching("ferry")',
    'Won(p) :- Player(p), Safe("ferry")',
]

# Each command changes several facts together. String IDs match SETUP.
const EFFECTS = {
    "take": {"add": [["Has", "keeper", "key"]], "remove": [["Loose", "key"]]},
    "unlock": {"add": [["Unlocked", "chest"]], "remove": [["Locked", "chest"]]},
    "open": {"add": [["Open", "chest"]], "remove": [["Unlocked", "chest"]]},
    "take oil": {"add": [["Has", "keeper", "oil"]], "remove": [["Inside", "chest", "oil"]]},
    "light": {"add": [["Lit", "beacon"]], "remove": [["Dark", "beacon"], ["Has", "keeper", "oil"]]},
    "signal": {"add": [["Safe", "ferry"]], "remove": [["Approaching", "ferry"]]},
}

var engine := MudEngine.new()
var available: MudPreparedQuery

func _init():
    if engine.apply(SETUP) == null:
        push_error(engine.last_error())
        return
    engine.create_index("CanDo", [0, 1])
    available = engine.prepare("CanDo(p,i,verb)", ["p", "i"])
    if available == null:
        push_error(engine.last_error())

func query(pattern: String) -> Array:
    var rows = engine.query(pattern)
    if rows == null:
        push_error(engine.last_error())
        return []
    return rows

func actions(item: String) -> Array[String]:
    var result: Array[String] = []
    if available == null:
        return result
    var rows = available.query(["keeper", item])
    if rows == null:
        push_error(available.last_error())
        return result
    for row in rows:
        result.append(row[0])
    return result

func perform(item: String, verb: String) -> Dictionary:
    # A terminal edit or a previous click may have invalidated the displayed button.
    if verb not in actions(item):
        return {"error": "That action is no longer available."}
    if verb == "inspect":
        return {}
    if not EFFECTS.has(verb):
        return {"error": "No game handler for " + verb}
    var changes: Dictionary = EFFECTS[verb]
    var delta = engine.apply_facts(changes.add, changes.remove)
    if delta == null:
        return {"error": engine.last_error()}
    return delta
