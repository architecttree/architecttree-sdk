"""Tasks made from a model: a request (Japanese and English), the change
that sets up where it starts, the tool calls that do it, the answer, and
what the model must look like afterwards.

The calls are what a careful assistant does with the guide: read the model,
change it with edit_model or import_sysml, check it with validate_model,
and answer briefly. Every task is run on a local server before it becomes
an example (runner.py), so nothing here has to be trusted.
"""

from __future__ import annotations

import random
from dataclasses import dataclass, field

from .model import Model, usable

READ_SYSML = ("read_model", {"format": "sysml"})
VALIDATE = ("validate_model", {})

# Names for definitions the tasks add or rename to.
NEW_DEFINITIONS = [
    "Sensor",
    "Actuator",
    "Housing",
    "Cable",
    "Charger",
    "Antenna",
    "Speaker",
    "Fan",
    "Valve",
    "Bracket",
    "Encoder",
    "Relay",
    "Switch",
    "Filter",
    "Gearbox",
    "Bumper",
    "Router",
    "Logger",
    "Dock",
    "Light",
    "Horn",
    "Lock",
    "Panel",
    "Hinge",
    "Spring",
]
RENAME_SUFFIXES = ["Unit", "Module", "Assembly", "Device", "Block"]
MULTIPLICITIES = ["2", "3", "4", "6", "8", "0..1", "1..*", "0..*"]

KIND_WORDS = {
    "PartUsage": ("part", "part"),
    "PortUsage": ("port", "port"),
    "AttributeUsage": ("属性", "attribute"),
}


@dataclass
class Task:
    kind: str
    ja: str
    en: str
    answer_ja: str
    answer_en: str
    # Tool calls (name, arguments without project) of the conversation.
    calls: list[tuple[str, dict]]
    # edit_model ops applied before the conversation (not part of it).
    setup: list[dict] = field(default_factory=list)
    # Start from an empty project instead of the source model.
    empty: bool = False
    # What must hold afterwards: qualified names present / absent, and
    # properties of elements.
    present: list[str] = field(default_factory=list)
    absent: list[str] = field(default_factory=list)
    properties: dict[str, dict] = field(default_factory=dict)
    # The model must not change (questions).
    unchanged: bool = False
    # Names the request and calls touch (for the overlap with the eval set).
    names: set[str] = field(default_factory=set)

    @property
    def key(self) -> str:
        return f"{self.kind}:{self.en}"


def last(qualified: str) -> str:
    return qualified.rsplit("::", 1)[-1]


def add_feature(model: Model, element: dict) -> Task | None:
    """Delete a usage before the conversation; the request adds it back."""
    kind = element["type"]
    if kind not in KIND_WORDS:
        return None
    qualified = model.qualified(element)
    owner = model.owner(element)
    if not qualified or not owner or model.children(element):
        return None
    word_ja, word_en = KIND_WORDS[kind]
    owner_q = qualified.rsplit("::", 1)[0]
    name = element["name"]
    ops: list[dict] = []
    properties: dict = {}
    if kind == "AttributeUsage":
        attribute_type = (element.get("properties") or {}).get("attributeType")
        if model.typing(element) or model.referenced(element):
            return None
        if attribute_type:
            properties["attributeType"] = attribute_type
        type_ja = f"{attribute_type} 型の" if attribute_type else ""
        type_en = f" of type {attribute_type}" if attribute_type else ""
        type_text = f" : {attribute_type}" if attribute_type else ""
        type_name = attribute_type
        typing_op = None
    else:
        found = model.typing(element)
        if not found:
            return None
        relationship, target = found
        target_q = model.qualified(target)
        if not target_q or model.referenced(element, besides={relationship["id"]}):
            return None
        type_name = target["name"]
        type_ja = f"{type_name} 型の"
        type_en = f" of type {type_name}"
        type_text = f" : {type_name}"
        typing_op = {
            "op": "create",
            "kind": "relationship",
            "id": "t1",
            "data": {"type": "FeatureTyping", "source": "new", "target": target_q},
        }
    multiplicity = (element.get("properties") or {}).get("multiplicity")
    if multiplicity and kind != "AttributeUsage":
        properties["multiplicity"] = multiplicity
    data = {"type": kind, "name": name, "owner": owner_q}
    if properties:
        data["properties"] = properties
    ops.append({"op": "create", "kind": "element", "id": "new", "data": data})
    if typing_op:
        ops.append(typing_op)
    many_ja = f"（多重度 {multiplicity}）" if multiplicity and kind != "AttributeUsage" else ""
    many_en = f" with multiplicity {multiplicity}" if multiplicity and kind != "AttributeUsage" else ""
    owner_name = owner["name"]
    what_ja = f"{type_ja}{' ' if type_ja and word_ja.isascii() else ''}{word_ja}"
    return Task(
        kind=f"add-{word_en}",
        ja=f"{owner_name} に {what_ja} {name} を足してください{many_ja}。",
        en=f"Add {'an' if word_en == 'attribute' else 'a'} {word_en} {name}{type_en}{many_en} to {owner_name}.",
        answer_ja=f"{owner_name} に {word_en} {name}{type_text} を足しました。validate_model の誤りは 0 件です。",
        answer_en=f"I added {word_en} {name}{type_text} to {owner_name}. validate_model reports no errors.",
        setup=[{"op": "delete", "kind": "element", "id": qualified}],
        calls=[READ_SYSML, ("edit_model", {"ops": ops}), VALIDATE],
        present=[qualified],
        properties={qualified: properties} if properties else {},
        names={owner_name, name} | ({type_name} if type_name else set()),
    )


def rename(model: Model, element: dict, rng: random.Random) -> Task | None:
    qualified = model.qualified(element)
    if not qualified:
        return None
    old = element["name"]
    taken = model.names()
    candidates = [old + s for s in RENAME_SUFFIXES if old + s not in taken]
    if not candidates:
        return None
    new = rng.choice(candidates)
    new_q = qualified.rsplit("::", 1)[0] + "::" + new if "::" in qualified else new
    word = {
        "PartDefinition": "part def",
        "PortDefinition": "port def",
        "RequirementDefinition": "requirement def",
        "StateDefinition": "state def",
        "ActionDefinition": "action def",
        "PartUsage": "part",
    }[element["type"]]
    return Task(
        kind="rename",
        ja=f"{word} {old} の名前を {new} に変えてください。",
        en=f"Rename the {word} {old} to {new}.",
        answer_ja=f"{word} {old} の名前を {new} に変えました。validate_model の誤りは 0 件です。",
        answer_en=f"I renamed the {word} {old} to {new}. validate_model reports no errors.",
        calls=[
            READ_SYSML,
            ("edit_model", {"ops": [{"op": "update", "kind": "element", "id": qualified, "data": {"name": new}}]}),
            VALIDATE,
        ],
        present=[new_q],
        absent=[qualified],
        names={old, new},
    )


def delete(model: Model, element: dict) -> Task | None:
    if element["type"] not in KIND_WORDS:
        return None
    qualified = model.qualified(element)
    owner = model.owner(element)
    if not qualified or not owner or model.children(element):
        return None
    found = model.typing(element)
    besides = {found[0]["id"]} if found else set()
    if model.referenced(element, besides=besides):
        return None
    word = KIND_WORDS[element["type"]][1]
    word_ja = KIND_WORDS[element["type"]][0]
    name, owner_name = element["name"], owner["name"]
    return Task(
        kind="delete",
        ja=f"{owner_name} の {word_ja} {name} を消してください。",
        en=f"Delete the {word} {name} of {owner_name}.",
        answer_ja=f"{owner_name} の {word} {name} を消しました。validate_model の誤りは 0 件です。",
        answer_en=f"I deleted the {word} {name} of {owner_name}. validate_model reports no errors.",
        calls=[
            READ_SYSML,
            ("edit_model", {"ops": [{"op": "delete", "kind": "element", "id": qualified}]}),
            VALIDATE,
        ],
        absent=[qualified],
        names={owner_name, name},
    )


def multiplicity(model: Model, element: dict, rng: random.Random) -> Task | None:
    qualified = model.qualified(element)
    owner = model.owner(element)
    if not qualified or not owner:
        return None
    current = (element.get("properties") or {}).get("multiplicity")
    choices = [m for m in MULTIPLICITIES if m != current]
    new = rng.choice(choices)
    name, owner_name = element["name"], owner["name"]
    return Task(
        kind="multiplicity",
        ja=f"{owner_name} の part {name} の多重度を {new} にしてください。",
        en=f"Set the multiplicity of the part {name} of {owner_name} to {new}.",
        answer_ja=f"{owner_name} の part {name} の多重度を {new} にしました。validate_model の誤りは 0 件です。",
        answer_en=f"I set the multiplicity of part {name} of {owner_name} to {new}. validate_model reports no errors.",
        calls=[
            READ_SYSML,
            (
                "edit_model",
                {
                    "ops": [
                        {
                            "op": "update",
                            "kind": "element",
                            "id": qualified,
                            "data": {"properties": {"multiplicity": new}},
                        }
                    ]
                },
            ),
            VALIDATE,
        ],
        properties={qualified: {"multiplicity": new}},
        names={owner_name, name},
    )


def add_definitions(model: Model, package: dict, rng: random.Random) -> Task | None:
    qualified = model.qualified(package)
    if not qualified or "::" in qualified:
        return None
    taken = model.names()
    free = [n for n in NEW_DEFINITIONS if n not in taken]
    if len(free) < 2:
        return None
    new = rng.sample(free, rng.randint(1, 3))
    body = " ".join(f"part def {n};" for n in new)
    listed_ja = "、".join(new)
    listed_en = new[0] if len(new) == 1 else ", ".join(new[:-1]) + " and " + new[-1]
    return Task(
        kind="add-definitions",
        ja=f"パッケージ {qualified} に part def {listed_ja} を足してください。",
        en=f"Add the part def{'s' if len(new) > 1 else ''} {listed_en} to the package {qualified}.",
        answer_ja=f"パッケージ {qualified} に part def {listed_ja} を足しました。validate_model の誤りは 0 件です。",
        answer_en=f"I added the part def{'s' if len(new) > 1 else ''} {listed_en} to the package {qualified}. validate_model reports no errors.",
        calls=[
            READ_SYSML,
            ("import_sysml", {"text": f"package {qualified} {{ {body} }}", "append": True}),
            VALIDATE,
        ],
        present=[f"{qualified}::{n}" for n in new],
        names={qualified, *new},
    )


def question_parts(model: Model, definition: dict) -> Task | None:
    if not model.qualified(definition):
        return None
    parts = []
    for child in sorted(model.children(definition), key=lambda e: e.get("name") or ""):
        if child.get("type") != "PartUsage" or not usable(child.get("name")):
            continue
        found = model.typing(child)
        parts.append((child["name"], found[1]["name"] if found else None))
    if not parts:
        return None
    name = definition["name"]
    ja_items = "、".join(f"{p}（{t} 型）" if t else p for p, t in parts)
    en_items = ", ".join(f"{p} : {t}" if t else p for p, t in parts)
    return Task(
        kind="question-parts",
        ja=f"{name} はどんな部品（part）を持っていますか。",
        en=f"Which parts does {name} have?",
        answer_ja=f"{name} の部品は {len(parts)} 個です: {ja_items}。",
        answer_en=f"{name} has {len(parts)} part{'s' if len(parts) > 1 else ''}: {en_items}.",
        calls=[READ_SYSML],
        unchanged=True,
        names={name} | {p for p, _ in parts},
    )


def question_ports(model: Model, definition: dict) -> Task | None:
    if not model.qualified(definition):
        return None
    ports = []
    for child in sorted(model.children(definition), key=lambda e: e.get("name") or ""):
        if child.get("type") != "PortUsage" or not usable(child.get("name")):
            continue
        found = model.typing(child)
        ports.append((child["name"], found[1]["name"] if found else None))
    name = definition["name"]
    if not ports:
        return None
    ja_items = "、".join(f"{p}（{t} 型）" if t else p for p, t in ports)
    en_items = ", ".join(f"{p} : {t}" if t else p for p, t in ports)
    return Task(
        kind="question-ports",
        ja=f"{name} のポートを教えてください。",
        en=f"What ports does {name} have?",
        answer_ja=f"{name} のポートは {len(ports)} 個です: {ja_items}。",
        answer_en=f"{name} has {len(ports)} port{'s' if len(ports) > 1 else ''}: {en_items}.",
        calls=[READ_SYSML],
        unchanged=True,
        names={name} | {p for p, _ in ports},
    )


def build(sysml: str, ja: str, en: str, names: list[str]) -> Task:
    """Build a whole (small) model from its description, as SysML text."""
    package = names[0] if names else ""
    return Task(
        kind="build",
        ja=ja,
        en=en,
        answer_ja=f"SysML v2 のテキストでパッケージ {package} を作りました。validate_model の誤りは 0 件です。",
        answer_en=f"I built the package {package} from SysML v2 text. validate_model reports no errors.",
        calls=[("import_sysml", {"text": sysml}), VALIDATE],
        empty=True,
        present=[package] if package else [],
        names=set(names),
    )


def derive(model: Model, rng: random.Random, limit: int) -> list[Task]:
    """Up to `limit` tasks of different kinds from one model."""
    candidates: list[Task] = []
    usages = model.of_type("PartUsage", "PortUsage", "AttributeUsage")
    definitions = model.of_type(
        "PartDefinition", "PortDefinition", "RequirementDefinition", "StateDefinition", "ActionDefinition"
    )
    part_defs = model.of_type("PartDefinition")
    makers = []
    for u in usages:
        makers.append(lambda u=u: add_feature(model, u))
        makers.append(lambda u=u: delete(model, u))
        if u["type"] == "PartUsage":
            makers.append(lambda u=u: multiplicity(model, u, rng))
    for d in definitions:
        makers.append(lambda d=d: rename(model, d, rng))
    for d in part_defs:
        makers.append(lambda d=d: question_parts(model, d))
        makers.append(lambda d=d: question_ports(model, d))
    for p in model.of_type("Package"):
        makers.append(lambda p=p: add_definitions(model, p, rng))
    rng.shuffle(makers)
    by_kind: dict[str, list[Task]] = {}
    for make in makers:
        task = make()
        if task:
            by_kind.setdefault(task.kind, []).append(task)
    # Round robin over the kinds, so one model gives a mix.
    kinds = sorted(by_kind)
    rng.shuffle(kinds)
    seen = set()
    while len(candidates) < limit and any(by_kind[k] for k in kinds):
        for k in kinds:
            if by_kind[k] and len(candidates) < limit:
                task = by_kind[k].pop(0)
                if task.key not in seen:
                    seen.add(task.key)
                    candidates.append(task)
    return candidates
