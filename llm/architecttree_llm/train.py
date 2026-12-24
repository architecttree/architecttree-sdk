"""Training a LoRA adapter with MLX-LM and putting the result on Ollama
(docs/design/local-llm.md, 23d).

The heavy steps (mlx_lm.lora, mlx_lm.fuse, llama.cpp's converter,
llama-quantize, ollama create) run from mac.sh. What is here is what can be
decided and tested without a Mac: which examples fit, the training
settings, the Modelfile and the table that compares two evaluations.
"""

from __future__ import annotations

import json
import math
import re
from collections.abc import Callable
from dataclasses import asdict, dataclass
from pathlib import Path

from .dataset import read_jsonl, write_jsonl

SPLITS = ("train", "valid", "test")


@dataclass
class Settings:
    """The training settings (mlx_lm.lora's config keys), with the
    defaults chosen for a 30B-class model on a 128GB Mac."""

    max_seq_length: int = 16384
    batch_size: int = 1
    grad_accumulation_steps: int = 4
    epochs: float = 1.0
    max_iters: int = 2000
    num_layers: int = 16
    rank: int = 16
    scale: float = 20.0
    dropout: float = 0.05
    learning_rate: float = 1e-5
    seed: int = 1


def iterations(n_train: int, settings: Settings) -> int:
    """mlx_lm.lora counts iterations in batches: one pass over the
    training set is n_train / batch_size of them."""
    if n_train <= 0:
        return 0
    wanted = math.ceil(settings.epochs * n_train / max(settings.batch_size, 1))
    return max(1, min(wanted, settings.max_iters)) if settings.max_iters > 0 else max(1, wanted)


def lora_config(model: str, data: Path, adapters: Path, n_train: int, n_valid: int, settings: Settings) -> dict:
    """The config file for `mlx_lm.lora -c` (YAML; JSON is YAML too)."""
    iters = iterations(n_train, settings)
    return {
        "model": model,
        "train": True,
        "fine_tune_type": "lora",
        "data": str(data),
        "adapter_path": str(adapters),
        "seed": settings.seed,
        "num_layers": settings.num_layers,
        "batch_size": settings.batch_size,
        "grad_accumulation_steps": settings.grad_accumulation_steps,
        "iters": iters,
        "learning_rate": settings.learning_rate,
        "max_seq_length": settings.max_seq_length,
        # The examples are long (the guide and the tool definitions alone are
        # thousands of tokens): trade time for memory.
        "grad_checkpoint": True,
        # The loss is on the whole conversation: mask_prompt would keep only
        # the last answer and drop the tool calls, which are what is learned.
        "mask_prompt": False,
        "lora_parameters": {"rank": settings.rank, "scale": settings.scale, "dropout": settings.dropout},
        "steps_per_report": 10,
        "steps_per_eval": max(50, min(200, iters // 10 or 50)),
        "val_batches": min(25, max(n_valid, 1)),
        "save_every": 100,
        "test_batches": -1,
    }


def stats(lengths: list[int]) -> dict:
    if not lengths:
        return {"count": 0}
    s = sorted(lengths)

    def at(q: float) -> int:
        return s[min(len(s) - 1, int(q * len(s)))]

    return {"count": len(s), "median": at(0.5), "p95": at(0.95), "max": s[-1]}


def prepare(source: Path, out: Path, count: Callable[[dict], int], max_tokens: int, limit: int = 0) -> dict[str, dict]:
    """Copies train/valid/test.jsonl from `source` to `out`, leaving out
    the examples longer than `max_tokens` (MLX-LM would cut their end,
    which is the final answer). `limit` keeps only the first N training
    examples. Returns, for each split, how many were kept and dropped and
    the lengths of the kept ones."""
    out.mkdir(parents=True, exist_ok=True)
    report: dict[str, dict] = {}
    for name in SPLITS:
        rows = read_jsonl(source / f"{name}.jsonl")
        if name == "train" and limit:
            rows = rows[:limit]
        kept, lengths, dropped = [], [], 0
        for row in rows:
            n = count(row)
            if n > max_tokens:
                dropped += 1
                continue
            kept.append({k: v for k, v in row.items() if k != "meta"})
            lengths.append(n)
        if kept or name != "test":
            write_jsonl(out / f"{name}.jsonl", kept)
        report[name] = {"kept": len(kept), "dropped": dropped, "tokens": stats(lengths)}
    if not report["train"]["kept"] or not report["valid"]["kept"]:
        raise ValueError(
            f"no training or validation example of at most {max_tokens} tokens in {source}: "
            "run make data first, or raise MAX_SEQ_LENGTH"
        )
    return report


def tokenizer_counter(model: str) -> Callable[[dict], int]:
    """Counts an example's tokens the way MLX-LM's chat dataset does:
    the model's chat template with the tools. Needs transformers (it comes
    with mlx-lm)."""
    from transformers import AutoTokenizer

    tokenizer = AutoTokenizer.from_pretrained(model)

    def count(example: dict) -> int:
        return len(tokenizer.apply_chat_template(example["messages"], tools=example.get("tools"), tokenize=True))

    return count


def rough_counter(example: dict) -> int:
    """A guess without a tokenizer: about 3 characters a token for this
    mix of English, Japanese, JSON and SysML."""
    return len(json.dumps(example, ensure_ascii=False)) // 3


# --- Modelfile --------------------------------------------------------------

INSTRUCTION = re.compile(
    r"^(FROM|ADAPTER|TEMPLATE|SYSTEM|PARAMETER|LICENSE|MESSAGE|REQUIRES|RENDERER|PARSER)\b\s*(.*)$", re.IGNORECASE
)


def modelfile_entries(text: str) -> list[tuple[str, str]]:
    """The instructions of a Modelfile (as `ollama show --modelfile`
    prints it), each with its whole value; values in triple quotes may run
    over several lines."""
    entries: list[tuple[str, str]] = []
    lines = text.splitlines()
    i = 0
    while i < len(lines):
        line = lines[i]
        i += 1
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        m = INSTRUCTION.match(line.strip())
        if not m:
            continue
        name, value = m.group(1).upper(), m.group(2)
        if value.startswith('"""') and (value.count('"""') < 2):
            parts = [value]
            while i < len(lines):
                parts.append(lines[i])
                i += 1
                if '"""' in lines[i - 1]:
                    break
            value = "\n".join(parts)
        entries.append((name, value))
    return entries


def modelfile(base: str, gguf: Path, num_ctx: int, note: str = "") -> str:
    """A Modelfile for the converted model: the base model's chat template,
    parameters and license (so tool calls are written and read the same
    way), with FROM the GGUF file and the context length set."""
    entries = modelfile_entries(base)
    if not any(name == "TEMPLATE" for name, _ in entries):
        raise ValueError("the base model's Modelfile has no TEMPLATE: tool calls would not work")
    out = []
    if note:
        out += [f"# {line}" for line in note.splitlines()]
    out.append(f"FROM {gguf}")
    for name, value in entries:
        if name in ("FROM", "ADAPTER"):
            continue
        if name == "PARAMETER" and value.split()[:1] == ["num_ctx"]:
            continue
        out.append(f"{name} {value}")
    out.append(f"PARAMETER num_ctx {num_ctx}")
    return "\n".join(out) + "\n"


# --- comparing evaluations --------------------------------------------------


def _summary(report: dict, key: str) -> dict:
    return report.get("summary", {}).get(key, {})


def _rate(s: dict) -> str:
    if not s.get("total"):
        return "–"
    return f"{100 * s['passed'] / s['total']:.0f}% ({s['passed']}/{s['total']})"


def compare(reports: list[tuple[str, dict]]) -> str:
    """A Markdown table of evaluations side by side (architecttree-link
    eval's report.json): pass rates by category, then the tool calls,
    their mistakes and the speed. The last column is the one being
    judged; it is compared with the one before it."""
    if not reports:
        return "No report.\n"
    labels = [label for label, _ in reports]
    categories = sorted({k for _, r in reports for k in r.get("summary", {}) if k != "all"})
    lines = [
        "| | " + " | ".join(labels) + " |",
        "|---|" + "---|" * len(labels),
        "| **all** | " + " | ".join(_rate(_summary(r, "all")) for _, r in reports) + " |",
    ]
    for c in categories:
        lines.append(f"| {c} | " + " | ".join(_rate(_summary(r, c)) for _, r in reports) + " |")

    def per_run(field: str, fmt: str) -> str:
        cells = []
        for _, r in reports:
            s = _summary(r, "all")
            cells.append(fmt.format(s.get(field, 0) / s["total"]) if s.get("total") else "–")
        return " | ".join(cells)

    lines.append("| tool calls a run | " + per_run("tool_calls", "{:.1f}") + " |")
    lines.append("| call mistakes a run | " + per_run("call_errors", "{:.2f}") + " |")
    lines.append(
        "| stopped early | " + " | ".join(str(_summary(r, "all").get("stopped", 0)) for _, r in reports) + " |"
    )
    lines.append("| seconds a run | " + per_run("seconds", "{:.0f}") + " |")
    speeds = []
    for _, r in reports:
        s = _summary(r, "all")
        g = s.get("generation_seconds", 0)
        speeds.append(f"{s.get('output_tokens', 0) / g:.0f}" if g else "–")
    lines.append("| tokens a second | " + " | ".join(speeds) + " |")

    notes = []
    settings = [r.get("settings", {}) for _, r in reports]
    for key, what in (
        ("cases", "case sets"),
        ("langs", "languages"),
        ("repeat", "rounds"),
        ("profile", "tool profiles"),
    ):
        if len({json.dumps(s.get(key)) for s in settings}) > 1:
            notes.append(f"- The runs differ in {what}: the numbers do not compare one to one.")
    if len(reports) >= 2:
        before, after = _summary(reports[-2][1], "all"), _summary(reports[-1][1], "all")
        if before.get("total") and after.get("total"):
            b = before["passed"] / before["total"]
            a = after["passed"] / after["total"]
            if a > b:
                verdict = f"{labels[-1]} passes more than {labels[-2]} ({100 * (a - b):+.0f} points): worth adopting."
            elif a == b:
                verdict = f"{labels[-1]} passes as many as {labels[-2]}: no gain, do not adopt it as it is."
            else:
                verdict = f"{labels[-1]} passes fewer than {labels[-2]} ({100 * (a - b):+.0f} points): do not adopt it; look at the data."
            notes.insert(0, "- " + verdict)
    models = ", ".join(f"{label} = `{s.get('model', '?')}`" for label, s in zip(labels, settings))
    return "\n".join(lines) + "\n\n" + (("\n".join(notes) + "\n\n") if notes else "") + f"Models: {models}.\n"


def settings_dict(settings: Settings) -> dict:
    return asdict(settings)
