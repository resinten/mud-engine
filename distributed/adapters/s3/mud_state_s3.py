"""Long-lived MUD state adapter. Only the coordinator needs AWS credentials."""
from contextlib import closing
import json
import re
import sys
import uuid

import boto3
from boto3.s3.transfer import TransferConfig
from botocore.config import Config
from botocore.exceptions import ClientError


class AdapterError(Exception):
    """Only messages safe for coordinator stderr."""


def parse_uri(uri):
    # A dedicated non-root prefix makes accidental bucket-wide operations harder.
    parsed = re.fullmatch(r"s3://([a-z0-9][a-z0-9.-]{1,61}[a-z0-9])/([^?#\\]+)", uri)
    if not parsed:
        raise AdapterError("expected s3://bucket/nonempty-prefix")
    bucket, prefix = parsed.groups()
    prefix = prefix.removesuffix("/")
    if any(part in ("", ".", "..") for part in prefix.split("/")) or not prefix.isprintable():
        raise AdapterError("invalid S3 prefix")
    return bucket, prefix + "/"


class S3:
    def __init__(self, uri):
        self.bucket, self.prefix = parse_uri(uri)
        self.writer = uuid.uuid4().hex
        self.etag = None
        self.client = boto3.client("s3", config=Config(
            connect_timeout=10, read_timeout=60,
            retries={"mode": "standard", "total_max_attempts": 4},
        ))
        self.transfer = TransferConfig(use_threads=False)

    def object_key(self, key):
        if not re.fullmatch(r"[a-f0-9]{32}/(batch-[0-9]+|snapshot-[0-9]+-[0-9]+\.mud)", key):
            raise AdapterError("invalid state object key")
        return self.prefix + key

    def download(self, key, path):
        result = self.client.get_object(Bucket=self.bucket, Key=key)
        with closing(result["Body"]) as stream, open(path, "wb") as output:
            for data in stream.iter_chunks(chunk_size=1024 * 1024):
                output.write(data)
        return result["ETag"]

    def open(self, path):
        try:
            self.etag = self.download(self.prefix + "CURRENT", path)
        except ClientError as exc:
            if exc.response["Error"]["Code"] != "NoSuchKey":
                raise
            # Never bootstrap over a missing manifest, a denied read or a
            # concurrent initialization. Initial publication also uses CAS.
            listing = self.client.list_objects_v2(
                Bucket=self.bucket, Prefix=self.prefix, MaxKeys=1)
            if listing.get("Contents"):
                raise AdapterError("missing CURRENT in nonempty S3 prefix")
        return {"version": 1, "exists": self.etag is not None, "writer": self.writer}

    def request(self, msg):
        op = msg["op"]
        if op == "get":
            self.download(self.object_key(msg["key"]), msg["file"])
        elif op == "put":
            if not msg["key"].startswith(self.writer + "/"):
                raise AdapterError("cannot write another coordinator's object")
            # The managed transfer can multipart-upload large shard files.
            self.client.upload_file(msg["file"], self.bucket, self.object_key(msg["key"]),
                                    Config=self.transfer)
        elif op == "publish" and msg["key"] == "CURRENT":
            condition = {"IfNoneMatch": "*"} if self.etag is None else {"IfMatch": self.etag}
            with open(msg["file"], "rb") as body:
                result = self.client.put_object(
                    Bucket=self.bucket, Key=self.prefix + "CURRENT", Body=body, **condition)
            self.etag = result["ETag"]
        elif op == "remove":
            keys = [{"Key": self.object_key(key)} for key in msg["keys"]]
            result = self.client.delete_objects(
                Bucket=self.bucket, Delete={"Objects": keys, "Quiet": True})
            if result.get("Errors"):
                raise AdapterError("S3 could not remove all obsolete objects")
        else:
            raise AdapterError("unknown adapter operation")
        return {}


def main():
    backend = None
    for line in sys.stdin.buffer:
        try:
            msg = json.loads(line)
            if backend is None:
                if msg.get("op") != "open" or msg.get("version") != 1:
                    raise AdapterError("expected state protocol v1")
                backend = S3(msg["uri"])
                reply = backend.open(msg["file"])
            else:
                reply = backend.request(msg)
            response = {"ok": True, **reply}
        except AdapterError as exc:
            response = {"error": str(exc)}
        except ClientError as exc:
            code = exc.response["Error"]["Code"]
            if code in ("PreconditionFailed", "ConditionalRequestConflict"):
                code += " (CURRENT changed, restart from published state)"
            response = {"error": f"S3 {exc.operation_name}: {code}"}
        except Exception as exc:
            # SDK errors can contain URLs, signed headers or profile details.
            response = {"error": type(exc).__name__}
        print(json.dumps(response), flush=True)


if __name__ == "__main__":
    main()
