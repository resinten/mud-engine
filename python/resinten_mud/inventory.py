"""Single-writer item forest for Python games using resinten_mud.

Roots are host-defined places (e.g. actor:17). Child edges are the sole
physical location, independent of provenance. Persist rows with the world.
The host authorizes moves and publishes facts in its normal engine batch.
"""

from collections import defaultdict
from uuid import uuid4


class Inventory:
    def __init__(self, definitions, rows, roots):
        self.definitions = definitions
        self.rows = rows
        self.roots = set(roots)
        self.children = defaultdict(set)
        if self.roots.intersection(rows):
            raise ValueError("Ambiguous item root")
        for key, row in rows.items():
            self.children[row["parent"]].add(key)
        for key, row in rows.items():
            self._check(key, row, row["parent"], row["slot"])

    def root(self, key):
        seen = set()
        while key not in self.roots:
            if key in seen or key not in self.rows:
                raise ValueError("Cycle or unknown location")
            seen.add(key)
            key = self.rows[key]["parent"]
        return key

    def contents(self, parent):
        return sorted(self.children.get(parent, ()))

    def _check(self, key, row, parent, slot):
        kind = row["kind"]
        if kind not in self.definitions or key in self.roots:
            raise ValueError("Unknown item type or reserved ID")
        cursor = parent
        seen = {key}
        while cursor not in self.roots:
            if cursor in seen or cursor not in self.rows:
                raise ValueError("Cycle or unknown location")
            seen.add(cursor)
            cursor = self.rows[cursor]["parent"]
        siblings = self.children.get(parent, set())
        if parent in self.rows:
            spec = self.definitions[self.rows[parent]["kind"]]
            if len(siblings - {key}) >= spec.get("capacity", 0):
                raise ValueError("Container full")
            if "accepts" in spec and kind not in spec["accepts"]:
                raise ValueError("Incompatible contents")
        if slot:
            if parent not in self.roots or slot not in self.definitions[kind].get(
                "slots", {}
            ):
                raise ValueError("Invalid equipment slot")
            used = set(self.definitions[kind]["slots"][slot])
            for other in siblings - {key}:
                obj = self.rows[other]
                if obj["slot"] and used.intersection(
                    self.definitions[obj["kind"]]["slots"][obj["slot"]]
                ):
                    raise ValueError("Equipment position occupied")

    def add(self, kind, parent, *, owner="", **properties):
        key = "i" + uuid4().hex
        row = dict(
            kind=kind, parent=parent, slot="", owner=owner, properties=properties
        )
        self._check(key, row, parent, "")
        self.rows[key] = row
        self.children[parent].add(key)
        return key

    def fits(self, key, parent, slot=""):
        try:
            self._check(key, self.rows[key], parent, slot)
        except (KeyError, ValueError):
            return False
        return True

    def move(self, key, parent, *, slot=""):
        """Validate before touching either edge. Equipment is a slot on a root edge."""
        row = self.rows[key]
        self._check(key, row, parent, slot)
        self.children[row["parent"]].remove(key)
        row.update(parent=parent, slot=slot)
        self.children[parent].add(key)

    def consume(self, key):
        if self.children.get(key):
            raise ValueError("Container still has contents")
        row = self.rows.pop(key)
        self.children[row["parent"]].remove(key)
        self.children.pop(key, None)
        return row

    def facts(self):
        for key, row in self.rows.items():
            yield ("Item", key)
            yield ("InstanceOf", key, row["kind"])
            yield ("ContainedIn", key, row["parent"])
            if row["owner"]:
                yield ("OwnedBy", key, row["owner"])
            if row["slot"]:
                yield ("EquippedAt", row["parent"], key, row["slot"])
