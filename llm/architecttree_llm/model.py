"""A model as read_model (format json) gives it, with the lookups the
tasks need: qualified names, owners, types."""

from __future__ import annotations

import re
from dataclasses import dataclass

# Names that can be written in SysML without quotes and used as an id in
# edit_model. Elements with other names are left out of tasks.
SIMPLE_NAME = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*$")

# SysML v2 keywords that cannot be names (a subset that matters here).
KEYWORDS = {
    "about",
    "abstract",
    "accept",
    "action",
    "actor",
    "after",
    "alias",
    "all",
    "allocate",
    "allocation",
    "analysis",
    "and",
    "as",
    "assert",
    "assign",
    "assume",
    "at",
    "attribute",
    "bind",
    "binding",
    "by",
    "calc",
    "case",
    "comment",
    "concern",
    "connect",
    "connection",
    "constraint",
    "decide",
    "def",
    "default",
    "defined",
    "dependency",
    "derived",
    "do",
    "doc",
    "else",
    "end",
    "entry",
    "enum",
    "event",
    "exhibit",
    "exit",
    "expose",
    "filter",
    "first",
    "flow",
    "for",
    "fork",
    "frame",
    "from",
    "hastype",
    "if",
    "implies",
    "import",
    "in",
    "include",
    "individual",
    "inout",
    "interface",
    "istype",
    "item",
    "join",
    "language",
    "library",
    "locale",
    "loop",
    "merge",
    "message",
    "meta",
    "metadata",
    "nonunique",
    "not",
    "objective",
    "occurrence",
    "of",
    "or",
    "ordered",
    "out",
    "package",
    "parallel",
    "part",
    "perform",
    "port",
    "private",
    "protected",
    "public",
    "redefines",
    "ref",
    "references",
    "render",
    "rendering",
    "rep",
    "require",
    "requirement",
    "return",
    "satisfy",
    "send",
    "snapshot",
    "specializes",
    "stakeholder",
    "standard",
    "state",
    "subject",
    "subsets",
    "succession",
    "then",
    "timeslice",
    "to",
    "transition",
    "until",
    "use",
    "variant",
    "variation",
    "verification",
    "verify",
    "via",
    "view",
    "viewpoint",
    "when",
    "while",
    "xor",
    "true",
    "false",
    "null",
    "open",
    "close",
}


def usable(name: str | None) -> bool:
    return bool(name) and bool(SIMPLE_NAME.match(name)) and name not in KEYWORDS


@dataclass
class Model:
    elements: dict[str, dict]
    relationships: list[dict]

    @classmethod
    def from_json(cls, data: dict) -> Model:
        return cls(
            elements={e["id"]: e for e in data.get("elements", [])},
            relationships=list(data.get("relationships", [])),
        )

    def owner(self, element: dict) -> dict | None:
        owner = element.get("owner")
        return self.elements.get(owner) if owner else None

    def qualified(self, element: dict) -> str | None:
        """Package::Def::usage, or None when a name on the way is not usable
        (or the element comes from a library)."""
        names = []
        current: dict | None = element
        while current is not None:
            if not usable(current.get("name")) or current.get("library"):
                return None
            names.append(current["name"])
            current = self.owner(current)
        return "::".join(reversed(names))

    def children(self, element: dict) -> list[dict]:
        return [e for e in self.elements.values() if e.get("owner") == element["id"]]

    def typing(self, element: dict) -> tuple[dict, dict] | None:
        """(the FeatureTyping, its target) of a usage, when it has exactly one."""
        found = [r for r in self.relationships if r.get("type") == "FeatureTyping" and r.get("source") == element["id"]]
        if len(found) != 1:
            return None
        target = self.elements.get(found[0].get("target"))
        return (found[0], target) if target else None

    def referenced(self, element: dict, besides: set[str] | None = None) -> bool:
        """Whether a relationship other than `besides` points at the element
        (or at one it owns), so that deleting it would take more with it."""
        ids = {element["id"]} | {c["id"] for c in self.descendants(element)}
        besides = besides or set()
        for r in self.relationships:
            if r.get("id") in besides:
                continue
            for key in ("source", "target", "source_via", "target_via"):
                if r.get(key) in ids:
                    return True
        return False

    def descendants(self, element: dict) -> list[dict]:
        out = []
        stack = self.children(element)
        while stack:
            child = stack.pop()
            out.append(child)
            stack.extend(self.children(child))
        return out

    def of_type(self, *types: str) -> list[dict]:
        found = [e for e in self.elements.values() if e.get("type") in types]
        return sorted(found, key=lambda e: (self.qualified(e) or "", e["id"]))

    def names(self) -> set[str]:
        return {e["name"] for e in self.elements.values() if e.get("name")}

    def find(self, qualified: str) -> dict | None:
        for element in self.elements.values():
            if self.qualified(element) == qualified:
                return element
        return None
