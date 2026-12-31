"""Exercise a packaged C# consumer against the Python checkpoint format."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from resinten_mud import Engine


with TemporaryDirectory() as folder:
    before = Path(folder) / "Python 猫.mud"
    after = Path(folder) / "C# 猫.mud"
    world = Engine()
    world.apply(["Out(t,x) :- Source(t,x)"])
    world.apply_facts(add=[("Source", "a\0猫", -(2**63))])
    world.save(before)
    subprocess.run([sys.argv[1], before, after], check=True, timeout=30)
    Engine.verify(after)
    world.load(after)
    assert world.query("Out(t,x)") == [{"t": "C#", "x": 2**63 - 1}]
    assert world.apply_facts(remove=[("Source", "C#", 2**63 - 1)])["removed"]
    assert not world.exists("Out(_,_)")
    print("Python → C# → Python checkpoint exchange passed")
