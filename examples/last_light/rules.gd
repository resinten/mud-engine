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
    "take": ['-Loose("key")', 'Has("keeper","key")'],
    "unlock": ['-Locked("chest")', 'Unlocked("chest")'],
    "open": ['-Unlocked("chest")', 'Open("chest")'],
    "take oil": ['-Inside("chest","oil")', 'Has("keeper","oil")'],
    "light": ['-Dark("beacon")', '-Has("keeper","oil")', 'Lit("beacon")'],
    "signal": ['-Approaching("ferry")', 'Safe("ferry")'],
}

var engine := MudEngine.new()

func _init():
    transact(SETUP)

func transact(lines: Array) -> Dictionary:
    var answer: Dictionary = {}
    for command in ["begin"] + lines + ["commit"]:
        answer = JSON.parse_string(engine.execute(command))
        if answer.has("error"):
            push_error(answer.error)
            break
    return answer

func query(pattern: String) -> Array:
    var answer: Dictionary = JSON.parse_string(engine.execute("?" + pattern))
    if answer.has("error"):
        push_error(answer.error)
        return []
    return answer.rows

func actions(item: String) -> Array[String]:
    var result: Array[String] = []
    for row in query('CanDo("keeper",%s,verb)' % JSON.stringify(item)):
        result.append(row.verb)
    return result

func perform(item: String, verb: String) -> Dictionary:
    # A terminal edit or a previous click may have invalidated the displayed button.
    if verb not in actions(item):
        return {"error": "That action is no longer available."}
    if verb == "inspect":
        return {}
    if not EFFECTS.has(verb):
        return {"error": "No game handler for " + verb}
    return transact(EFFECTS[verb])
