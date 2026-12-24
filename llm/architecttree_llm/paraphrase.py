"""Rewording the requests with a local model on Ollama, so the trained
model sees more ways of asking. Only the request changes; the tool calls
and results stay the ones the server really gave.

Only models whose license lets their output be used to train another
model may reword (the plan, docs/design/local-llm.md). Claude's output is
never used: Anthropic's terms forbid using it to build competing models.
"""

from __future__ import annotations

import copy
import json
import re
import urllib.request

# Model families (as `ollama list` names them) under licenses that allow
# training on their output (Apache 2.0 or MIT, as of 2026-12). Check the
# license of the exact model before adding to this list.
ALLOWED = ("qwen", "gpt-oss", "mistral", "granite", "olmo", "phi")

NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_.:]*[A-Za-z0-9_]|[A-Za-z_]")
NUMBER = re.compile(r"\d+(?:\.\.\d+|\.\.\*)?")

PROMPT = {
    "ja": (
        "次の頼みごとを、意味を変えずに別の言い方で 1 つ書き直してください。"
        "英字の名前（{names}）と数は一字も変えずにそのまま使ってください。"
        "書き直した頼みごとだけを、日本語で答えてください。\n\n{text}"
    ),
    "en": (
        "Rewrite the following request once in other words without changing its meaning. "
        "Keep every name ({names}) and number exactly as written. "
        "Answer with the rewritten request only, in English.\n\n{text}"
    ),
}


def allowed(model: str) -> bool:
    return model.lower().startswith(ALLOWED)


def kept(original: str, reworded: str) -> bool:
    """Whether the rewording keeps every name and number, and is a request
    of about the same size that is not the same text."""
    reworded = reworded.strip()
    if not reworded or reworded == original.strip():
        return False
    if not (len(original) / 2 <= len(reworded) <= len(original) * 2 + 40):
        return False
    for name in set(NAME.findall(original)):
        if not re.search(rf"(?<![A-Za-z0-9_]){re.escape(name)}(?![A-Za-z0-9_])", reworded):
            return False
    for number in set(NUMBER.findall(original)):
        if number not in reworded:
            return False
    return True


class Ollama:
    def __init__(self, url: str, model: str, timeout: float = 600):
        self.url = url.rstrip("/")
        self.model = model
        self.timeout = timeout

    def reword(self, text: str, lang: str) -> str:
        names = ", ".join(sorted(set(NAME.findall(text)))) or "-"
        body = {
            "model": self.model,
            "stream": False,
            "think": False,
            "options": {"temperature": 0.8},
            "messages": [{"role": "user", "content": PROMPT[lang].format(names=names, text=text)}],
        }
        request = urllib.request.Request(
            self.url + "/api/chat", data=json.dumps(body).encode(), headers={"Content-Type": "application/json"}
        )
        with urllib.request.urlopen(request, timeout=self.timeout) as response:
            answer = json.load(response)
        return answer.get("message", {}).get("content", "").strip().strip('"「」')


def reworded_example(example: dict, text: str, variant: int) -> dict:
    out = copy.deepcopy(example)
    for m in out["messages"]:
        if m["role"] == "user":
            m["content"] = text
            break
    out["meta"] = {**out.get("meta", {}), "paraphrase": variant}
    return out
