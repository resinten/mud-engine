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

    def endpoint(environ, respond):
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
        yield client, deny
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
    one = run([first])[0]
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


if __name__ == "__main__":
    with emulator() as (client, deny):
        test_recovery(client, deny)
        test_multipart(client)
        for uri in ["s3://bucket", "s3://bucket/", "s3://user:secret@bucket/test",
                    "s3://bucket/../test", "s3://bucket/test?key=value", "unknown://bucket/test"]:
            run([], uri=uri, fail=True)
