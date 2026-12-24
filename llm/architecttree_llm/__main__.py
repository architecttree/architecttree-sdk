"""python3 -m architecttree_llm <command>: making training data for a
local model (docs/design/local-llm.md, 23c). See README.md."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import secrets
import sys
from collections import Counter
from pathlib import Path

from . import dataset, paraphrase, sources, tasks, train
from .model import Model
from .runner import LoadError, Source, load, modeling_tools, read_json, run
from .server import HttpServer, ServerError

DEFAULT_DATA = Path(os.environ.get("ARCHITECTTREE_LLM_DATA", "~/architecttree-llm/data")).expanduser()
DEFAULT_SERVER = "http://localhost:5173"
GUIDE_PROMPT = "sysml-v2-guide"
BUILT_IN_GUIDE = Path(__file__).resolve().parents[2] / "link" / "src" / "assist" / "guide.md"


def log(*args: object) -> None:
    print(*args, file=sys.stderr, flush=True)


def cmd_sources(args: argparse.Namespace) -> int:
    found: list[Source] = []
    if args.samples:
        repo = Path(args.repo).expanduser() if args.repo else sources.repository_root(Path(__file__).resolve())
        if not repo:
            log("sources: the samples are in the ArchitectTree repository; give its folder with --repo")
            return 2
        found += sources.samples(repo)
    if args.project:
        token = os.environ.get("ARCHITECTTREE_SOURCE_TOKEN") or os.environ.get("ARCHITECTTREE_TOKEN")
        remote = HttpServer(args.source_server, token)
        for name in args.project:
            found.append(sources.project(remote, name))
    if args.synthetic:
        found += sources.synthetic(args.synthetic, args.seed)
    sources.save(args.data, found)
    counts = Counter(s.origin for s in found)
    log(f"sources: saved {len(found)} in {args.data / 'sources'} ({dict(counts)})")
    return 0


def guide_of(server: HttpServer) -> tuple[str, str]:
    text = server.prompt(GUIDE_PROMPT)
    if text:
        return text, "server"
    return BUILT_IN_GUIDE.read_text(encoding="utf-8"), "built-in"


def cmd_build(args: argparse.Namespace) -> int:
    server = HttpServer(args.server, os.environ.get("ARCHITECTTREE_TOKEN"))
    try:
        tools = modeling_tools(server.tools())
        guide, where = guide_of(server)
    except ServerError as e:
        log(f"build: {e}")
        return 1
    log(f"build: {args.server}, guide from the {where}, {len(tools)} tools")
    languages = args.lang.split(",")
    all_sources = sources.load_all(args.data)
    if args.limit:
        all_sources = all_sources[: args.limit]
    done_path = args.data / "done.txt"
    done = set(done_path.read_text().split()) if done_path.exists() and not args.fresh else set()
    examples_path = args.data / "examples.jsonl"
    rejected_path = args.data / "rejected.jsonl"
    if args.fresh:
        for p in (examples_path, rejected_path, done_path):
            p.unlink(missing_ok=True)
    run_id = secrets.token_hex(3)
    n = 0
    made = rejected = 0
    args.data.mkdir(parents=True, exist_ok=True)
    with (
        examples_path.open("a", encoding="utf-8") as out,
        rejected_path.open("a", encoding="utf-8") as bad,
        done_path.open("a") as done_file,
    ):
        for source in all_sources:
            if source.id in done:
                continue
            rng = random.Random(hashlib.sha256(f"{args.seed}:{source.id}".encode()).digest())
            n += 1
            try:
                probe = server.create_project(f"llm-{run_id}-{n:05d}")
                load(server, probe, source)
                model = Model.from_json(read_json(server, probe))
            except (LoadError, ServerError) as e:
                bad.write(json.dumps({"source": source.id, "kind": "load", "why": str(e)[:300]}) + "\n")
                rejected += 1
                done_file.write(source.id + "\n")
                continue
            todo = tasks.derive(model, rng, args.tasks_per_source)
            if source.ja and source.en:
                todo.insert(0, tasks.build(source.sysml or "", source.ja, source.en, source.names))
            for task in todo:
                n += 1
                try:
                    outcome = run(server, source, task, f"llm-{run_id}-{n:05d}", guide, tools, languages)
                except (LoadError, ServerError) as e:
                    outcome = None
                    why = str(e)[:300]
                if outcome and not outcome.rejected:
                    for example in outcome.examples:
                        out.write(json.dumps(example, ensure_ascii=False) + "\n")
                    made += len(outcome.examples)
                else:
                    why = outcome.rejected if outcome else why
                    bad.write(
                        json.dumps({"source": source.id, "kind": task.kind, "request": task.en, "why": why}) + "\n"
                    )
                    rejected += 1
            done_file.write(source.id + "\n")
            out.flush()
            log(f"build: {source.id}: {len(todo)} tasks ({made} examples, {rejected} rejected so far)")
    log(f"build: {made} examples in {examples_path}, {rejected} rejected (see {rejected_path})")
    return 0


def cmd_paraphrase(args: argparse.Namespace) -> int:
    if not paraphrase.allowed(args.model) and not args.license_checked:
        log(
            f"paraphrase: {args.model} is not in the list of models whose license allows training on their "
            f"output ({', '.join(paraphrase.ALLOWED)}). Check its license, then pass --license-checked."
        )
        return 2
    examples = dataset.read_jsonl(args.data / "examples.jsonl")
    if args.limit:
        examples = examples[: args.limit]
    ollama = paraphrase.Ollama(args.ollama, args.model)
    out = []
    kept = dropped = 0
    for i, example in enumerate(examples, start=1):
        if example.get("meta", {}).get("kind") == "build":
            continue  # long descriptions: rewording risks losing a detail
        text = dataset.request_of(example)
        lang = example.get("meta", {}).get("lang", "en")
        for variant in range(1, args.variants + 1):
            try:
                reworded = ollama.reword(text, lang)
            except OSError as e:
                log(f"paraphrase: {args.ollama}: {e}")
                return 1
            if paraphrase.kept(text, reworded):
                out.append(paraphrase.reworded_example(example, reworded, variant))
                kept += 1
            else:
                dropped += 1
        if i % 50 == 0:
            log(f"paraphrase: {i}/{len(examples)} ({kept} kept, {dropped} dropped)")
    dataset.write_jsonl(args.data / "paraphrased.jsonl", out)
    log(f"paraphrase: {kept} kept, {dropped} dropped (a name or number lost) → {args.data / 'paraphrased.jsonl'}")
    return 0


def cmd_split(args: argparse.Namespace) -> int:
    examples = dataset.read_jsonl(args.data / "examples.jsonl") + dataset.read_jsonl(args.data / "paraphrased.jsonl")
    if not examples:
        log(f"split: no examples in {args.data}; run build first")
        return 1
    cases = dataset.load_evals(Path(args.evals) if args.evals else dataset.EVALS)
    splits, dropped = dataset.split(examples, cases, args.valid, args.test, args.arguments)
    for name, rows in splits.items():
        dataset.write_jsonl(args.data / f"{name}.jsonl", rows)
    log(
        "split: "
        + ", ".join(f"{name} {len(rows)}" for name, rows in splits.items())
        + f"; dropped {dropped['eval']} close to the eval set, {dropped['repeat']} repeats"
    )
    return 0


def cmd_stats(args: argparse.Namespace) -> int:
    examples = dataset.read_jsonl(args.data / "examples.jsonl")
    rejected = dataset.read_jsonl(args.data / "rejected.jsonl")
    print(f"examples: {len(examples)}")
    for key in ("origin", "kind", "lang"):
        counts = Counter(e.get("meta", {}).get(key) for e in examples)
        print(f"  by {key}: " + ", ".join(f"{k} {v}" for k, v in sorted(counts.items(), key=lambda kv: str(kv[0]))))
    print(f"rejected: {len(rejected)}")
    for why, count in Counter(r.get("why", "")[:80] for r in rejected).most_common(10):
        print(f"  {count:5d}  {why}")
    return 0


def settings_of(args: argparse.Namespace) -> train.Settings:
    s = train.Settings()
    for field in train.settings_dict(s):
        value = getattr(args, field, None)
        if value is not None:
            setattr(s, field, value)
    return s


def cmd_prepare(args: argparse.Namespace) -> int:
    if args.rough:
        count = train.rough_counter
    else:
        try:
            count = train.tokenizer_counter(args.model)
        except ImportError:
            log("prepare: needs transformers (it comes with mlx-lm: run mac.sh setup), or --rough to guess")
            return 2
    settings = settings_of(args)
    try:
        report = train.prepare(args.data, args.out, count, settings.max_seq_length, args.limit)
    except ValueError as e:
        log(f"prepare: {e}")
        return 1
    for name, r in report.items():
        t = r["tokens"]
        lengths = f", tokens median {t['median']} p95 {t['p95']} max {t['max']}" if t["count"] else ""
        log(f"prepare: {name} {r['kept']} kept, {r['dropped']} longer than {settings.max_seq_length} left out{lengths}")
    config = train.lora_config(
        args.model, args.out, args.adapters, report["train"]["kept"], report["valid"]["kept"], settings
    )
    (args.out / "lora.yaml").write_text(json.dumps(config, indent=2) + "\n", encoding="utf-8")
    (args.out / "prepare.json").write_text(
        json.dumps({"model": args.model, "settings": train.settings_dict(settings), "splits": report}, indent=2) + "\n",
        encoding="utf-8",
    )
    log(f"prepare: {config['iters']} iterations → {args.out / 'lora.yaml'}")
    return 0


def cmd_modelfile(args: argparse.Namespace) -> int:
    base = Path(args.base).read_text(encoding="utf-8")
    try:
        text = train.modelfile(base, Path(args.gguf), args.num_ctx, args.note or "")
    except ValueError as e:
        log(f"modelfile: {e}")
        return 1
    Path(args.out).write_text(text, encoding="utf-8")
    return 0


def cmd_compare(args: argparse.Namespace) -> int:
    reports = []
    for item in args.report:
        label, _, path = item.rpartition("=")
        path_ = Path(path)
        if path_.is_dir():
            path_ = path_ / "report.json"
        if not path_.exists():
            log(f"compare: no {path_}; skipped")
            continue
        reports.append((label or path_.parent.name, json.loads(path_.read_text(encoding="utf-8"))))
    table = train.compare(reports)
    if args.out:
        Path(args.out).write_text(table, encoding="utf-8")
    print(table, end="")
    return 0 if reports else 1


def parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="python3 -m architecttree_llm", description=__doc__)
    p.add_argument("--data", type=Path, default=DEFAULT_DATA, help=f"where the data goes (default {DEFAULT_DATA})")
    sub = p.add_subparsers(dest="command", required=True)

    s = sub.add_parser("sources", help="collect the models: samples, your own projects, synthetic ones")
    s.add_argument("--samples", action="store_true", help="the tutorials' and the playground's samples")
    s.add_argument("--repo", help="the ArchitectTree repository (found by itself when sdk/llm is in it)")
    s.add_argument("--project", action="append", help="one of your own projects, owner/slug (repeat for more)")
    s.add_argument("--source-server", default="https://architecttree.com", help="where --project is read from")
    s.add_argument("--synthetic", type=int, default=0, help="how many synthetic models")
    s.add_argument("--seed", type=int, default=1)
    s.set_defaults(func=cmd_sources)

    b = sub.add_parser("build", help="run the tasks on a local server and record the examples")
    b.add_argument("--server", default=DEFAULT_SERVER, help=f"a local server (default {DEFAULT_SERVER})")
    b.add_argument("--tasks-per-source", type=int, default=6)
    b.add_argument("--lang", default="ja,en")
    b.add_argument("--seed", type=int, default=1)
    b.add_argument("--limit", type=int, default=0, help="only the first N sources")
    b.add_argument("--fresh", action="store_true", help="start over instead of going on")
    b.set_defaults(func=cmd_build)

    r = sub.add_parser("paraphrase", help="reword the requests with a local model (optional)")
    r.add_argument("--model", required=True, help="an Ollama model whose license allows training on its output")
    r.add_argument("--ollama", default="http://127.0.0.1:11434")
    r.add_argument("--variants", type=int, default=1)
    r.add_argument("--limit", type=int, default=0)
    r.add_argument("--license-checked", action="store_true", help="for a model not in the built-in list")
    r.set_defaults(func=cmd_paraphrase)

    t = sub.add_parser("split", help="drop what is close to the eval set, write train/valid/test.jsonl")
    t.add_argument("--valid", type=float, default=0.05)
    t.add_argument("--test", type=float, default=0.05)
    t.add_argument("--evals", help="the eval cases' folder (default sdk/link/evals)")
    t.add_argument("--arguments", choices=["object", "string"], default="object", help="tool-call arguments as")
    t.set_defaults(func=cmd_split)

    st = sub.add_parser("stats", help="what was made and why examples were rejected")
    st.set_defaults(func=cmd_stats)

    defaults = train.Settings()
    pr = sub.add_parser("prepare", help="pick the examples that fit and write mlx_lm.lora's config (23d)")
    pr.add_argument("--model", required=True, help="the Hugging Face model trained (its tokenizer counts tokens)")
    pr.add_argument("--out", type=Path, required=True, help="where the training files and lora.yaml go")
    pr.add_argument("--adapters", type=Path, required=True, help="where mlx_lm.lora saves the adapter")
    pr.add_argument("--limit", type=int, default=0, help="only the first N training examples")
    pr.add_argument("--rough", action="store_true", help="guess lengths from characters instead of the tokenizer")
    for field, value in train.settings_dict(defaults).items():
        pr.add_argument("--" + field.replace("_", "-"), type=type(value), default=None, help=f"default {value}")
    pr.set_defaults(func=cmd_prepare)

    mf = sub.add_parser("modelfile", help="a Modelfile for a GGUF file with the base model's template (23d)")
    mf.add_argument("--base", required=True, help="the base model's Modelfile (ollama show --modelfile NAME)")
    mf.add_argument("--gguf", required=True)
    mf.add_argument("--num-ctx", type=int, default=32768)
    mf.add_argument("--note", help="a comment put at the top")
    mf.add_argument("--out", required=True)
    mf.set_defaults(func=cmd_modelfile)

    co = sub.add_parser("compare", help="evaluations side by side (report.json of architecttree-link eval)")
    co.add_argument("report", nargs="+", help="LABEL=PATH (report.json or its folder); the last one is judged")
    co.add_argument("--out", help="also write the table here")
    co.set_defaults(func=cmd_compare)
    return p


def main(argv: list[str] | None = None) -> int:
    args = parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
