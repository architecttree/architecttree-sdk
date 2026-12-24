"""A server in memory: just enough of edit_model, read_model and
validate_model for the runner's tests."""

from __future__ import annotations

import copy
import itertools
import json

from architecttree_llm.model import Model

TOOLS = [
    {
        "name": n,
        "description": f"{n} tool",
        "inputSchema": {"type": "object", "properties": {"project": {"type": "string"}}},
    }
    for n in [
        "list_projects",
        "read_model",
        "edit_model",
        "import_sysml",
        "validate_model",
        "create_project",
        "list_issues",
    ]
]

# Package Shop { port def Power; part def Battery { port outlet : Power; attribute capacity : Real; }
#   part def Robot { part battery : Battery [2]; } }
DOCUMENT = {
    "format": "architecttree",
    "version": 1,
    "elements": [
        {"id": "p", "name": "Shop", "owner": None, "type": "Package", "properties": {}},
        {"id": "pw", "name": "Power", "owner": "p", "type": "PortDefinition", "properties": {}},
        {"id": "b", "name": "Battery", "owner": "p", "type": "PartDefinition", "properties": {}},
        {"id": "bo", "name": "outlet", "owner": "b", "type": "PortUsage", "properties": {}},
        {
            "id": "bc",
            "name": "capacity",
            "owner": "b",
            "type": "AttributeUsage",
            "properties": {"attributeType": "Real"},
        },
        {"id": "r", "name": "Robot", "owner": "p", "type": "PartDefinition", "properties": {}},
        {"id": "rb", "name": "battery", "owner": "r", "type": "PartUsage", "properties": {"multiplicity": "2"}},
    ],
    "relationships": [
        {"id": "t1", "type": "FeatureTyping", "source": "bo", "target": "pw", "properties": {}},
        {"id": "t2", "type": "FeatureTyping", "source": "rb", "target": "b", "properties": {}},
    ],
}


class FakeServer:
    def __init__(self, errors: int = 0, fail: set[str] | None = None):
        self.projects: dict[str, dict] = {}
        self.versions: dict[str, int] = {}
        self.errors = errors
        self.fail = fail or set()
        self.calls: list[tuple[str, dict]] = []
        self.ids = itertools.count(1)

    def tools(self):
        return TOOLS

    def prompt(self, name):
        return "GUIDE"

    def create_project(self, slug):
        project = f"me/{slug}"
        self.projects[project] = {"elements": [], "relationships": []}
        self.versions[project] = 0
        return project

    def import_document(self, project, document):
        self.projects[project] = {
            "elements": copy.deepcopy(document["elements"]),
            "relationships": copy.deepcopy(document["relationships"]),
        }
        self.versions[project] += 1

    def _resolve(self, project, ref, created):
        if ref in created:
            return created[ref]
        model = Model.from_json(self.projects[project])
        found = model.find(ref)
        return found["id"] if found else ref

    def call(self, name, arguments):
        self.calls.append((name, arguments))
        project = arguments.get("project")
        if name in self.fail:
            return "Error: failed on purpose", True
        if name == "read_model":
            data = self.projects[project]
            if arguments.get("format") == "json":
                return json.dumps(data), False
            return f"// {project} version {self.versions[project]}\npackage ...", False
        if name == "validate_model":
            return json.dumps({"counts": {"error": self.errors}, "version": self.versions[project]}), False
        if name == "import_sysml":
            # Pretend the text was a package with what the test expects.
            data = self.projects[project]
            text = arguments["text"]
            package = text.split()[1]
            model = Model.from_json(data)
            owner = model.find(package)
            if not owner:
                owner = {
                    "id": f"n{next(self.ids)}",
                    "name": package,
                    "owner": None,
                    "type": "Package",
                    "properties": {},
                }
                data["elements"].append(owner)
            for word in text.split("part def ")[1:]:
                data["elements"].append(
                    {
                        "id": f"n{next(self.ids)}",
                        "name": word.split(";")[0],
                        "owner": owner["id"],
                        "type": "PartDefinition",
                        "properties": {},
                    }
                )
            self.versions[project] += 1
            return json.dumps({"version": self.versions[project]}), False
        if name == "edit_model":
            data = self.projects[project]
            created: dict[str, str] = {}
            for op in arguments["ops"]:
                if op["op"] == "create":
                    item = copy.deepcopy(op["data"])
                    item["id"] = f"n{next(self.ids)}"
                    item.setdefault("properties", {})
                    for key in ("owner", "source", "target"):
                        if key in item:
                            item[key] = self._resolve(project, item[key], created)
                    created[op["id"]] = item["id"]
                    data["elements" if op["kind"] == "element" else "relationships"].append(item)
                elif op["op"] == "update":
                    target = self._resolve(project, op["id"], created)
                    for e in data["elements"]:
                        if e["id"] == target:
                            props = op["data"].get("properties")
                            if props:
                                e["properties"] = {**e["properties"], **props}
                            if "name" in op["data"]:
                                e["name"] = op["data"]["name"]
                elif op["op"] == "delete":
                    target = self._resolve(project, op["id"], created)
                    data["elements"] = [e for e in data["elements"] if e["id"] != target]
                    data["relationships"] = [
                        r for r in data["relationships"] if target not in (r["source"], r["target"])
                    ]
            self.versions[project] += 1
            return json.dumps({"version": self.versions[project]}), False
        return "{}", False
