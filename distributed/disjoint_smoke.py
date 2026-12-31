"""Stress ordered publication, rollback and checkpoint boundaries under contention."""
from concurrent.futures import ThreadPoolExecutor
import json
import tempfile

from examples.service import DEFAULT, connect, service


def run():
    with tempfile.TemporaryDirectory() as directory:
        options = ["--state", directory, "--experimental-disjoint", "--workers", "4",
                   "--partitions", "4", "--checkpoint-every", "7"]
        with service(DEFAULT, *options) as (port, token, _, _):
            with connect(port, token) as admin:
                assert admin("Out(t,x) :- In(t,x)")["epoch"] == 1

                def worker(key):
                    with connect(port, token) as call:
                        results = []
                        for n in range(25):
                            if n % 5 == 0:
                                # The variable in the second fact fails after routing.
                                rejected = call(json.dumps([f"In({key},-1)", f"In({key},bad)"]))
                                assert "error" in rejected
                            changes = [f"In({key},{n})"]
                            reply = call(json.dumps(changes))
                            assert reply["added"] == [
                                {"table": name, "row": [key, n]} for name in ("In", "Out")]
                            assert reply["removed"] == []
                            results.append((reply["epoch"], changes, reply))
                        return results

                with ThreadPoolExecutor(max_workers=4) as pool:
                    commits = sorted(c for results in pool.map(worker, range(4)) for c in results)
                assert [c[0] for c in commits] == list(range(2, 102))
                status = admin("status")
                assert (status["epoch"], status["checkpoint_epoch"]) == (101, 98)
                print("Parallel groups", status["parallel_groups"], "transactions", status["parallel_transactions"])
                assert admin("?Out(t,-1)")["rows"] == []
                rows = admin("?Out(t,x)")["rows"]
                assert len(rows) == 100

        with service(DEFAULT, *options) as (port, token, _, _):
            with connect(port, token) as call:
                assert call("?Out(t,x)")["rows"] == rows
                epoch, changes, reply = commits[-1]
                assert call(json.dumps({"epoch": epoch, "changes": changes})) == reply
                assert call("halt")["halted"]
                assert call("restore 98")["restored"] == 98
                expected = {tuple(reply["added"][1]["row"]) for _, _, reply in commits[:-3]}
                restored = call("?Out(t,x)")["rows"]
                assert len(restored) == 97
                assert {(row["t"], row["x"]) for row in restored} == expected
                assert not call("resume")["halted"]
                for epoch, changes, reply in commits[-3:]:
                    assert call(json.dumps({"epoch": epoch, "changes": changes})) == reply
                assert call("?Out(t,x)")["rows"] == rows
                assert call("begin")["ok"]
                assert call("In(3,100)")["ok"]
                assert call("rollback")["ok"]
                assert call("?Out(3,100)")["rows"] == []
                print("Verified isolated replies, rejection, journal tail, exact retries and restore")


if __name__ == "__main__":
    run()
