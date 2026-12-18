"""Install the locally built extension before opening this example in Godot."""
from pathlib import Path
import shutil
import sys

project = Path(__file__).resolve().parent
binary = {"win32": "mud_godot.dll", "darwin": "libmud_godot.dylib",
          "linux": "libmud_godot.so"}[sys.platform]
source = project.parents[1] / "target" / "release" / binary
if not source.is_file():
    sys.exit("Build first with cargo build --release --locked -p mud_godot")
dest = project / "addons" / "mud" / "bin"
dest.mkdir(parents=True, exist_ok=True)
shutil.copy2(source, dest / binary)

# Register before first startup so the class exists while scripts are parsed.
listing = project / ".godot" / "extension_list.cfg"
listing.parent.mkdir(exist_ok=True)
paths = listing.read_text().splitlines() if listing.exists() else []
entry = "res://addons/mud/mud.gdextension"
if entry not in paths:
    listing.write_text("\n".join(paths + [entry]) + "\n")
print("Ready. Open", project / "project.godot")
