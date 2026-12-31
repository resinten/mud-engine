"""Run real coordinators and the installed S3 adapter against loopback Moto."""
from contextlib import contextmanager
import json
import logging
import os
from pathlib import Path
import subprocess
import tempfile
import threading

import boto3
from moto.server import DomainDispatcherApplication, create_backend_app
from werkzeug.serving import make_server

from smoke import CLUSTER

BUCKET = "mud-adapter-test"
URI = f"s3://{BUCKET}/world"


@contextmanager
def emulator():
    logging.getLogger("werkzeug").setLevel(logging.ERROR)
    app = DomainDispatcherApplication(create_backend_app)
    deny = set()
    writes = []

    def endpoint(environ, respond):
        if environ["REQUEST_METHOD"] in {"PUT", "POST", "DELETE"}:
            writes.append((environ["REQUEST_METHOD"], environ["PATH_INFO"]))
        if (environ["REQUEST_METHOD"] == "PUT"
                and any(environ["PATH_INFO"].endswith(k) for k in deny)):
            respond("403 Forbidden", [("Content-Type", "application/xml")])
            return [b"<Error><Code>AccessDenied</Code></Error>"]
        return app(environ, respond)

    server = make_server("127.0.0.1", 0, endpoint, threaded=True)
    url = f"http://127.0.0.1:{server.server_port}"
    for key in ("AWS_PROFILE", "AWS_DEFAULT_PROFILE", "AWS_SESSION_TOKEN"):
        os.environ.pop(key, None)
    os.environ.update(AWS_ACCESS_KEY_ID="testing", AWS_SECRET_ACCESS_KEY="testing",
                      AWS_DEFAULT_REGION="us-east-1", AWS_EC2_METADATA_DISABLED="true",
                      AWS_CONFIG_FILE=os.devnull, AWS_SHARED_CREDENTIALS_FILE=os.devnull,
                      AWS_IGNORE_CONFIGURED_ENDPOINT_URLS="false", AWS_ENDPOINT_URL_S3=url,
                      NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        client = boto3.client("s3", endpoint_url=url)
        client.create_bucket(Bucket=BUCKET)
        yield client, deny, writes
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


def run(lines, *args, fail=False, uri=URI):
    with tempfile.TemporaryDirectory() as cwd:
        p = subprocess.run([CLUSTER, "--state", uri, *args], cwd=cwd, text=True,
                           input="".join(line + "\n" for line in lines),
                           capture_output=True, timeout=60)
        assert (p.returncode != 0) == fail, (p.stdout[:250], p.stderr)
        assert not list(Path(cwd).iterdir())
        if fail:
            assert not p.stdout, p.stdout
            return p.stderr
        return list(map(json.loads, p.stdout.splitlines()))


def test_recovery(client, deny):
    def keys():
        return [o["Key"] for o in client.list_objects_v2(Bucket=BUCKET, Prefix="world/")["Contents"]]

    def head():
        return client.get_object(Bucket=BUCKET, Key="world/CURRENT")["Body"].read()

    first = '{"epoch":1,"changes":["A(0)","A(1)","B(t) :- A(t)"]}'
    second = '{"epoch":2,"changes":["-A(1)","A(2)"]}'
    third = '{"epoch":3,"changes":["A(3)"]}'
    one = run([first], "--durability", "journal")[0]
    assert one["epoch"] == 1
    retry, snap, two = run([first, "checkpoint", second], "--state-adapter", "mud-state-s3")
    assert retry == one and snap["checkpoint"] == 1 and two["epoch"] == 2
    retry, three = run([second, third])
    assert retry == two and three["epoch"] == 3
    assert "worker count" in run([], "--workers", "3", fail=True)

    current = head()
    deny.add("snapshot-3-1.mud")
    run(["checkpoint"], fail=True)
    assert head() == current and any(k.endswith("snapshot-3-0.mud") for k in keys())
    deny.clear()
    query, snap = run(["?B(t)", "checkpoint"])
    assert query["rows"] == [{"t": 0}, {"t": 2}, {"t": 3}] and snap["checkpoint"] == 3
    assert not any(k.endswith(("batch-1", "batch-2", "snapshot-1-0.mud")) for k in keys())
    assert run([third])[0] == three

    current = head()
    deny.add("/CURRENT")
    assert "AccessDenied" in run(["A(4)"], fail=True)
    deny.clear()
    assert head() == current and run(["?B(4)"])[0]["rows"] == []
    print("Restored snapshots and journals across writers, retried latest batch and survived failed publication")

    with subprocess.Popen([CLUSTER, "--state", URI], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as stale:
        stale.stdin.write("status\n")
        stale.stdin.flush()
        assert json.loads(stale.stdout.readline())["epoch"] == 3
        assert run(["A(4)"])[0]["epoch"] == 4
        out, err = stale.communicate("A(5)\n", timeout=20)
        assert stale.returncode != 0 and not out and "PreconditionFailed" in err, err
    assert run(["?B(4)", "?B(5)"]) == [{"rows": [{}]}, {"rows": []}]
    print("A competing coordinator could not overwrite a committed journal")

    tail = next(k for k in keys() if k.endswith("batch-4")
                and k.split("/")[1] in json.loads(head()[4:])["writers"].values())
    original = client.get_object(Bucket=BUCKET, Key=tail)["Body"].read()
    client.put_object(Bucket=BUCKET, Key=tail, Body=b"bad")
    assert "bad checksum" in run([], fail=True)
    client.put_object(Bucket=BUCKET, Key=tail, Body=original)
    snapshot = next(k for k in keys() if k.endswith("snapshot-3-1.mud"))
    client.put_object(Bucket=BUCKET, Key=snapshot, Body=b"bad")
    assert "checkpoint mismatch" in run([], fail=True)
    client.delete_object(Bucket=BUCKET, Key="world/CURRENT")
    assert "missing CURRENT" in run([], fail=True)
    print("Corrupt snapshots and missing manifests failed closed")


def test_multipart(client):
    # One shard exceeds the SDK's default 8 MiB multipart threshold.
    uri = f"s3://{BUCKET}/large"
    data = "a" * (1024 * 1024)
    lines = ["subscribe []", *(f'Big(0,{n},"{data}")' for n in range(9)), "checkpoint"]
    assert run(lines, uri=uri)[-1]["checkpoint"] == 9
    blobs = client.list_objects_v2(Bucket=BUCKET, Prefix="large/")["Contents"]
    assert any(o["Size"] > 8 * 1024 * 1024 and "-" in o["ETag"] for o in blobs)
    assert run(["tables Big"], uri=uri)[0]["tables"][0]["count"] == 9
    print("Restored a multipart shard larger than 8 MiB")


def test_checkpoint_only(deny, writes):
    uri = f"s3://{BUCKET}/checkpoint-only"
    writes.clear()
    # An ordinary EOF must also leave a new prefix untouched.
    first, status = run(["A(0)", "status"], uri=uri)
    assert status["durability"] == "checkpoint" and status["checkpoint_interval"] == 300
    assert first["epoch"] == 1 and status["durable_epoch"] == 0 and not writes
    with subprocess.Popen([CLUSTER, "--state", uri, "--checkpoint-every", "3"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        def call(line):
            proc.stdin.write(line + "\n")
            proc.stdin.flush()
            return json.loads(proc.stdout.readline())

        assert call("status")["epoch"] == 0
        assert call("A(1)")["epoch"] == 1
        assert call("A(0)")["epoch"] == 2
        assert not writes
        third = '{"epoch":3,"changes":["B(t) :- A(t)"]}'
        reply = call(third)
        assert reply["epoch"] == 3 and call("status")["durable_epoch"] == 3
        assert any(path.endswith("snapshot-3-0.mud") for _, path in writes)
        assert not any(path.endswith(("batch-1", "batch-2")) for _, path in writes)
        writes.clear()
        assert call("-A(1)")["epoch"] == 4
        assert call("halt")["halted"]
        assert call("restore 3")["restored"] == 3
        assert call("?B(1)")["rows"] == [{}]
        assert not call("resume")["halted"]
        assert call(third) == reply
        assert call("A(4)")["epoch"] == 4
        assert not writes
        assert call("checkpoint")["checkpoint"] == 4
        assert writes
        writes.clear()
        assert call("checkpoint")["checkpoint"] == 4
        assert call("A(5)")["epoch"] == 5
        proc.stdin.close()
        assert proc.wait(timeout=10) == 0
    status, rows = run(["status", "?B(t)"], uri=uri)
    assert status["epoch"] == 4 and rows["rows"] == [{"t": 0}, {"t": 1}, {"t": 4}]
    assert not writes
    print("No S3 writes on startup, normal commits, restore or exit between checkpoints")

    # The existing two-partition world can expand without an intermediate
    # publication. Move a subset, retry on another layout, then save the split.
    layout = ("--workers", "3", "--partitions", "8")
    initial, _, moved, check, rows2 = run(
        ["status", "halt", "rebalance [0,0,1,1,2,2,0,0]", "status", "?B(t)"],
        *layout, uri=uri)
    assert initial["placement"] == [0, 1, 2, 0, 1, 2, 0, 1]
    assert moved["moved"] == [1, 2, 3, 4, 7] and check["epoch"] == 4
    assert rows2 == rows and not writes
    assert run(["A(7)", "checkpoint"], *layout, uri=uri)[1]["checkpoint"] == 5
    writes.clear()
    status, expanded = run(["status", "?B(t)"], "--workers", "4", "--partitions", "8", uri=uri)
    assert len(status["worker_rows"]) == 4 and sum(status["worker_rows"]) == 8
    assert expanded["rows"] == rows["rows"] + [{"t": 7}] and not writes
    print("Expanded and moved S3 partitions without writing between checkpoints")

    _, promoted, pending, views = run(
        ["halt", "promote [1,7]", "status", "?B(t)"], *layout, uri=uri)
    assert promoted["dedicated_keys"] == [1, 7] and pending["dedication_pending"]
    assert views == expanded and not writes
    deny.add("CURRENT")
    assert "adapter" in run(["checkpoint"], *layout, "--dedicate", "[1,7]", uri=uri, fail=True)
    deny.clear()
    writes.clear()
    assert run(["status"], *layout, uri=uri)[0]["dedicated_keys"] == []
    assert not writes
    run(["halt", "promote [1,7]", "checkpoint", "checkpoint"], *layout, uri=uri)
    assert len(writes) == 1 and writes[0][1].endswith("/CURRENT"), writes
    writes.clear()
    status, views = run(["status", "?B(t)"], *layout, uri=uri)
    assert status["dedicated_keys"] == [1, 7] and views == expanded and not writes
    assert [shard["rows"] for shard in status["shards"][8:]] == [2, 2]
    run(["A(8)", "checkpoint"], *layout, uri=uri)
    assert run(["?B(7)"], *layout, uri=uri)[0]["rows"] == [{}]
    print("Promoted dedicated keys, recovered failed metadata publication and saved split objects")

    fresh = f"s3://{BUCKET}/interrupted"
    deny.add("snapshot-1-1.mud")
    run(["A(0)"], "--checkpoint-every", "1", uri=fresh, fail=True)
    deny.clear()
    assert run(["status"], uri=fresh)[0]["epoch"] == 0
    assert run(["A(1)", "checkpoint"], uri=fresh)[1]["checkpoint"] == 1
    print("Recovered a fresh prefix after a failed initial checkpoint")

    # Transition a live journal to checkpoints without losing its durable suffix.
    journal = f"s3://{BUCKET}/journal"
    run(["A(1)", "checkpoint", "A(2)"], "--durability", "journal", uri=journal)
    status, _, restored, _, _ = run(["status", "halt", "restore 1", "resume", "A(3)"], uri=journal)
    assert status["durability"] == "journal" and restored["restored"] == 1
    assert run(["?A(t)"], uri=journal)[0]["rows"] == [{"t": 1}, {"t": 3}]
    run(["A(4)", "checkpoint"], "--durability", "checkpoint", uri=journal)
    status, rows = run(["status", "?A(t)"], uri=journal)
    assert status["durability"] == "checkpoint" and status["checkpoint_epoch"] == 3
    assert rows["rows"] == [{"t": 1}, {"t": 3}, {"t": 4}]
    print("Verified persistent rollback and migration from journal to checkpoint mode")


if __name__ == "__main__":
    with emulator() as (client, deny, writes):
        test_checkpoint_only(deny, writes)
        test_recovery(client, deny)
        test_multipart(client)
        for uri in ["s3://bucket", "s3://bucket/", "s3://user:secret@bucket/test",
                    "s3://bucket/../test", "s3://bucket/test?key=value", "unknown://bucket/test"]:
            run([], uri=uri, fail=True)
