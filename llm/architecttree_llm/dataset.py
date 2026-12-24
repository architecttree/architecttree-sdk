"""Keeping the examples apart from the evaluation set, and writing the
files MLX-LM reads (train.jsonl, valid.jsonl, test.jsonl)."""

from __future__ import annotations

import hashlib
import json
import re
import tomllib
import unicodedata
from dataclasses import dataclass
from pathlib import Path

from .model import KEYWORDS

# sdk/llm/architecttree_llm/ → sdk/link/evals/
EVALS = Path(__file__).resolve().parents[2] / "link" / "evals"

IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
# Two examples whose touched names overlap this much (Jaccard) are too close.
OVERLAP = 0.5


def normalize_text(text: str) -> str:
    text = unicodedata.normalize("NFKC", text).lower()
    return re.sub(r"[\s。、．，.,!?！？「」『』()（）:：]+", "", text)


def normalize_name(name: str) -> str:
    return re.sub(r"[\s_\-]", "", name).lower()


def identifiers(text: str) -> set[str]:
    return {
        normalize_name(w)
        for w in IDENTIFIER.findall(text)
        if w not in KEYWORDS and w.lower() not in KEYWORDS and len(w) > 1
    }


@dataclass
class EvalCase:
    id: str
    requests: set[str]
    names: set[str]


def load_evals(folder: Path = EVALS) -> list[EvalCase]:
    cases = []
    for path in sorted(folder.glob("*.toml")):
        with path.open("rb") as f:
            data = tomllib.load(f)
        for case in data.get("case", []):
            names = identifiers(case.get("start") or "") | identifiers(case.get("reference") or "")
            names |= identifiers(case.get("en", ""))
            cases.append(
                EvalCase(
                    id=case["id"],
                    requests={normalize_text(case.get("ja", "")), normalize_text(case.get("en", ""))},
                    names=names,
                )
            )
    return cases


def request_of(example: dict) -> str:
    return next(m["content"] for m in example["messages"] if m["role"] == "user")


def too_close(example: dict, cases: list[EvalCase]) -> str | None:
    """The id of the eval case this example is (nearly) the same as."""
    request = normalize_text(request_of(example))
    names = {normalize_name(n) for n in example.get("meta", {}).get("names", [])}
    for case in cases:
        if request in case.requests:
            return case.id
        if names and case.names:
            jaccard = len(names & case.names) / len(names | case.names)
            if jaccard >= OVERLAP:
                return case.id
    return None


def fingerprint(example: dict) -> str:
    """Same request, calls and answer → same example (a question asked of
    two models has the same request and calls, but not the same answer)."""
    body = [request_of(example)]
    for m in example["messages"]:
        for call in m.get("tool_calls", []):
            arguments = dict(call["function"]["arguments"])
            arguments.pop("project", None)
            body.append(json.dumps([call["function"]["name"], arguments], sort_keys=True, ensure_ascii=False))
    body.append(example["messages"][-1].get("content", ""))
    return hashlib.sha256("\n".join(body).encode()).hexdigest()


def split_of(group: str, valid: float, test: float) -> str:
    """train, valid or test, the same for every example of a group (a
    source model), so a model is never in two of them."""
    x = int(hashlib.sha256(group.encode()).hexdigest()[:8], 16) / 0xFFFFFFFF
    if x < test:
        return "test"
    if x < test + valid:
        return "valid"
    return "train"


def for_training(example: dict, arguments: str = "object") -> dict:
    """The example as MLX-LM's tools format takes it: messages and tools,
    without our notes. `arguments` "string" writes tool-call arguments as
    JSON text, for chat templates that want that."""
    messages = []
    for m in example["messages"]:
        m = dict(m)
        if "tool_calls" in m and arguments == "string":
            m["tool_calls"] = [
                {
                    **c,
                    "function": {
                        **c["function"],
                        "arguments": json.dumps(c["function"]["arguments"], ensure_ascii=False),
                    },
                }
                for c in m["tool_calls"]
            ]
        messages.append(m)
    return {"messages": messages, "tools": example["tools"]}


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    with path.open(encoding="utf-8") as f:
        return [json.loads(line) for line in f if line.strip()]


def write_jsonl(path: Path, rows: list[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as f:
        for row in rows:
            f.write(json.dumps(row, ensure_ascii=False) + "\n")


def split(
    examples: list[dict], cases: list[EvalCase], valid: float, test: float, arguments: str = "object"
) -> tuple[dict[str, list[dict]], dict[str, int]]:
    """The examples by split, without those close to the eval set and
    without repeats, and counts of what was dropped."""
    out: dict[str, list[dict]] = {"train": [], "valid": [], "test": []}
    dropped = {"eval": 0, "repeat": 0}
    seen = set()
    for example in examples:
        if too_close(example, cases):
            dropped["eval"] += 1
            continue
        key = fingerprint(example)
        if key in seen:
            dropped["repeat"] += 1
            continue
        seen.add(key)
        group = example.get("meta", {}).get("source", key)
        out[split_of(group, valid, test)].append(for_training(example, arguments))
    return out, dropped
