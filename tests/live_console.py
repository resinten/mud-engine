"""Run the packaged CLI against a separate debug-enabled Godot process."""
import json
import os
import subprocess
import sys

godot, client = sys.argv[1:]
with subprocess.Popen(
    [godot, "--headless", "--path", "godot", "--script", "debug_smoke.gd"],
    stdout=subprocess.PIPE, text=True
) as game:
    try:
        session = next(line for line in game.stdout if line.startswith("SESSION "))
        info = json.loads(session.removeprefix("SESSION "))
        result = subprocess.run(
            [client, "--connect", str(info["port"]), "--json"],
            env={**os.environ, "MUD_DEBUG_TOKEN": info["token"]},
            input='?Player("tom")\nbegin\nPlayer("maya")\nCanPlay(p) :- Player(p)\ncommit\n?CanPlay(p)\nFinished()\n',
            capture_output=True, text=True, timeout=15, check=True
        )
        replies = [json.loads(line) for line in result.stdout.splitlines()]
        assert replies[0] == {"rows": [{}]}
        assert len(replies[4]["added"]) == 3
        assert replies[5] == {"rows": [{"p": "maya"}, {"p": "tom"}]}
        assert game.wait(timeout=5) == 0
        assert "Live edits passed" in game.stdout.read()
        print("Live Godot debug console passed")
    finally:
        if game.poll() is None:
            game.kill()
