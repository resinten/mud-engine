extends SceneTree

# Run via tests/godot_parity.py. JSON is only the cross-process test report.
const NAME = "Zoë \"猫\" 🚪"
const MINIMUM = -9223372036854775807 - 1
const MAXIMUM = 9223372036854775807
var failed := false

func check(ok: bool, message: String):
    if not ok:
        push_error(message)
        failed = true

func public_api(class_name_: String) -> Array:
    var methods := []
    for method in ClassDB.class_get_method_list(class_name_, true):
        methods.append(String(method.name))
    return methods

func _initialize():
    var paths = OS.get_cmdline_user_args()
    var e := MudEngine.with_threads(2)
    check(e.threads() == 2 and MudEngine.new().threads() == 1, "workers")
    var result := {}
    var setup: Array[String] = ["CanUse(p,i) :- Has(p,k), Opens(k,i)"]
    check(e.apply(setup) != null, e.last_error())
    var columns: Array[int] = [0, 1]
    check(e.create_index("Has", columns) == true, e.last_error())
    var plan = e.prepare("Has(p,k), Opens(k,i)", ["p"])
    result.api = [public_api("MudEngine"), public_api("MudPreparedQuery")]
    result.parameters = plan.parameters()
    result.columns = plan.columns()
    check(e.set_profiling(true) == true and e.profiling(), "profiling")
    check(e.subscribe(["CanUse"]) == true, e.last_error())
    var facts = [["Has", NAME, MINIMUM], ["Has", NAME, MINIMUM],
                 ["Opens", MINIMUM, MAXIMUM], ["Opens", MINIMUM, "door"]]
    result.add = e.apply_facts(facts, [])
    check(e.last_profile().rule_evaluations > 0, "profile counter")
    e.reset_profile()
    check(e.last_profile() == null and e.profiling(), "clear profile")
    e.set_profiling(false)
    result.duplicate = e.apply_facts(facts, [])
    result.lookup = e.contains("CanUse", [NAME, MAXIMUM])
    result.hits = e.contains_many("CanUse", [[NAME, MAXIMUM], [NAME, "missing"], [NAME, MAXIMUM]])
    result.groups = e.query_many("CanUse", [[NAME, null], ["absent", null],
        [null, null], [NAME, MAXIMUM], [NAME, null]])
    result.query = e.query("?CanUse(p,i)")
    result.bound = e.exists("CanUse(_,_)")
    result.single = plan.query([NAME])
    check(e.create_index("Opens", [0]) == true, e.last_error())
    result.prepared = plan.query_many([[NAME], ["missing"], [NAME]])
    result.rules = e.rules("Can")
    result.tables = e.tables("Can")
    check(e.prepare("CanUse(p,i)", ["bad"]) == null and e.last_error() != "", "bad plan")
    check(plan.query([]) == null and plan.last_error() != "", "plan arity")
    check(plan.query([NAME]) == result.single and plan.last_error() == "", "plan recovery")
    check(e.contains_many("Has", [[NAME, null]]) == null, "wildcard in key")
    check(e.query_many("Has", [[NAME]]) == null, "pattern arity")
    check(e.create_index("Has", [-1]) == null, "negative column")
    check(e.apply(["Bad(1)", "commit"]) == null and not e.in_transaction(), "batch command")
    check(e.apply(["Bad(1)", "broken"]) == null and not e.in_transaction(), "bad statement")
    check(e.apply_facts([["Bad", 1], ["Has", NAME]], []) == null, "bad arity")
    for bad in [null, true, 1.5, [], {}]:
        check(e.apply_facts([["Bad", 1]], [["Has", NAME, bad]]) == null, "invalid type")
        check(e.last_error() != "", "missing error")
    check(e.contains("Bad", [1]) == false and e.last_error() == "", "partial commit")
    check(e.execute_native("begin").ok, "begin")
    e.execute("Bad(1)")
    check(e.apply([]) == null and e.apply_facts([], []) == null, "nested transaction")
    check(e.compact() == null and e.in_transaction() and not e.exists("Bad(1)"), "transaction isolation")
    check(e.execute_native("rollback").ok, "rollback")
    check(e.execute_native("broken") == null and e.last_error() != "", "command errors")
    check(e.execute_native("?CanUse(p,i)").rows == result.query, "native command result")
    check(e.query_many("CanUse", []) == [] and e.contains_many("CanUse", []) == [], "empty input")
    check(e.create_index("Has", [0.5]) == null, "fractional column")
    var all_rows = e.prepare("CanUse(p,i)", [])
    check(all_rows.query([]).size() == 2, "no parameters")
    check(e.subscribe([]) == true, "mute")
    check(e.apply_facts([["Has", "temp", MINIMUM]], []).added == [], "muted additions")
    check(e.contains("CanUse", ["temp", "door"]), "muted view")
    check(e.apply_facts([], [["Has", "temp", MINIMUM]]).removed == [], "muted removals")
    var local = "user://parity-%s.mud" % OS.get_process_id()
    check(e.save(local) == true and e.verify(local) == true, e.last_error())
    e.subscribe_all()
    result.remove = e.apply_facts([], [["Has", NAME, MINIMUM]])
    check(plan.query([NAME]) == [], "stale plan")
    check(e.load(local) == true, e.last_error())
    DirAccess.remove_absolute(ProjectSettings.globalize_path(local))
    check(e.load(local) == null and e.verify(local) == null, "missing checkpoint")
    result.restored = plan.query([NAME])
    check(e.verify(paths[0]) == true and e.load(paths[0]) == true, e.last_error())
    check(e.threads() == 2, "worker configuration lost")
    var key = PackedByteArray([97, 0, 98])
    check(e.query("Special(x)") == [{"x": key}], "NUL in checkpoint")
    check(e.query_many("Special", [[null]]) == [[[key]]], "NUL in projection")
    check(e.contains("Special", [key]) and not e.contains("Special", ["a"]), "truncated key")
    check(e.apply_facts([["Special", PackedByteArray([255])]], []) == null, "invalid UTF-8")
    result.external = plan.query([NAME])
    result.compact = e.compact()
    result.final = e.apply_facts([["Has", "keeper", 7]], [])
    check(e.save(paths[1]) == true, e.last_error())
    result.catalog = e.tables("")
    e = null
    check(plan.query([NAME]) == result.external, "plan ownership")
    if not failed:
        print("PARITY ", JSON.stringify(result))
    quit(1 if failed else 0)
