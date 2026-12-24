"""Runs a task on a (local) server and turns it into examples.

For each task: a fresh project gets the source model, the setup ops make
the start, then the task's tool calls are made one by one and their real
results recorded. The task becomes an example only when every call
succeeded, validate_model reports no errors and the model ends as the task
says. The tool results are the server's own, so the model learns what it
will really read.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field

from .model import Model
from .server import Server
from .tasks import Task

# As sdk/link/src/assist/conversation.rs: tool results longer than this are
# cut, with the same note, so the examples look like the real conversation.
MAX_RESULT_CHARS = 24_000
CUT_NOTE = "\n[... cut: the result was longer. Read less at a time, e.g. read_model with root, types or limit.]"

# As sdk/link/src/assist/tools.rs (the profile "modeling").
MODELING_TOOLS = ["list_projects", "read_model", "edit_model", "import_sysml", "validate_model"]


def system_message(guide: str, project: str) -> str:
    """As conversation.rs's system_message."""
    return f'{guide}\n\nThe project to work on is {project}: pass "{project}" as the project argument of the tools.'


def cut(text: str) -> str:
    if len(text) <= MAX_RESULT_CHARS:
        return text
    return text[:MAX_RESULT_CHARS] + CUT_NOTE


def function_tool(tool: dict) -> dict:
    """An MCP tool definition as a chat template takes it (as llm.rs)."""
    return {
        "type": "function",
        "function": {
            "name": tool["name"],
            "description": tool.get("description", ""),
            "parameters": tool.get("inputSchema") or {"type": "object"},
        },
    }


def modeling_tools(all_tools: list[dict]) -> list[dict]:
    return [function_tool(t) for t in all_tools if t.get("name") in MODELING_TOOLS]


@dataclass
class Source:
    id: str
    origin: str  # sample, project, synthetic
    sysml: str | None = None
    document: dict | None = None
    ja: str | None = None
    en: str | None = None
    names: list[str] = field(default_factory=list)


@dataclass
class Outcome:
    examples: list[dict]
    rejected: str | None = None


def load(server: Server, project: str, source: Source) -> None:
    if source.document is not None:
        server.import_document(project, source.document)
    elif source.sysml:
        text, error = server.call("import_sysml", {"project": project, "text": source.sysml})
        if error:
            raise LoadError(text)


class LoadError(Exception):
    pass


def read_json(server: Server, project: str) -> dict:
    text, error = server.call("read_model", {"project": project, "format": "json"})
    if error:
        raise LoadError(text)
    return json.loads(text)


def validation_errors(text: str) -> int | None:
    try:
        return int(json.loads(text)["counts"]["error"])
    except (ValueError, KeyError, TypeError):
        return None


def version_of(server: Server, project: str) -> int | None:
    text, _ = server.call("validate_model", {"project": project})
    try:
        return int(json.loads(text)["version"])
    except (ValueError, KeyError, TypeError):
        return None


def check(server: Server, project: str, task: Task) -> str | None:
    """Why the model does not end as the task says, or None."""
    model = Model.from_json(read_json(server, project))
    for q in task.present:
        if not model.find(q):
            return f"{q} is missing"
    for q in task.absent:
        if model.find(q):
            return f"{q} is still there"
    for q, expected in task.properties.items():
        element = model.find(q)
        actual = (element or {}).get("properties") or {}
        for k, v in expected.items():
            if actual.get(k) != v:
                return f"{q}.{k} is {actual.get(k)!r}, not {v!r}"
    return None


def run(
    server: Server,
    source: Source,
    task: Task,
    slug: str,
    guide: str,
    tools: list[dict],
    languages: list[str],
) -> Outcome:
    project = server.create_project(slug)
    if not task.empty:
        load(server, project, source)
    if task.setup:
        text, error = server.call("edit_model", {"project": project, "ops": task.setup})
        if error:
            return Outcome([], f"setup failed: {text[:300]}")
    before = version_of(server, project) if task.unchanged else None

    steps: list[tuple[str, dict, str]] = []
    for name, arguments in task.calls:
        arguments = {"project": project, **arguments}
        text, error = server.call(name, arguments)
        if error:
            return Outcome([], f"{name} failed: {text[:300]}")
        if name == "validate_model":
            errors = validation_errors(text)
            if errors is None or errors > 0:
                return Outcome([], f"validate_model: {errors} errors")
        steps.append((name, arguments, cut(text)))

    if task.unchanged:
        if version_of(server, project) != before:
            return Outcome([], "the model changed")
    else:
        why = check(server, project, task)
        if why:
            return Outcome([], why)

    examples = []
    for lang in languages:
        request = task.ja if lang == "ja" else task.en
        answer = task.answer_ja if lang == "ja" else task.answer_en
        messages: list[dict] = [
            {"role": "system", "content": system_message(guide, project)},
            {"role": "user", "content": request},
        ]
        for i, (name, arguments, text) in enumerate(steps, start=1):
            call_id = f"call_{i}"
            messages.append(
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [
                        {"id": call_id, "type": "function", "function": {"name": name, "arguments": arguments}}
                    ],
                }
            )
            messages.append({"role": "tool", "tool_call_id": call_id, "name": name, "content": text})
        messages.append({"role": "assistant", "content": answer})
        examples.append(
            {
                "messages": messages,
                "tools": tools,
                "meta": {
                    "source": source.id,
                    "origin": source.origin,
                    "kind": task.kind,
                    "lang": lang,
                    "names": sorted(task.names),
                },
            }
        )
    return Outcome(examples)
