"""Where the models come from: the repository's samples (tutorials and the
playground), the user's own projects (chosen one by one) and synthetic
models. Each is saved as one JSON file under <data>/sources/<origin>/.

Other people's projects are never read, public or not: they did not agree
to their models being used for training.
"""

from __future__ import annotations

import json
import re
from dataclasses import asdict
from pathlib import Path

from . import synth
from .runner import Source
from .server import HttpServer


def repository_root(start: Path) -> Path | None:
    """The ArchitectTree repository this folder sits in (the samples live
    in frontend/, which the public SDK does not have)."""
    for folder in [start, *start.parents]:
        if (folder / "frontend" / "src" / "playground" / "sample.json").exists():
            return folder
    return None


def samples(repo: Path) -> list[Source]:
    found = []
    playground = repo / "frontend" / "src" / "playground" / "sample.json"
    found.append(Source(id="sample-playground", origin="sample", document=json.loads(playground.read_text())))
    for start in sorted((repo / "frontend" / "src" / "tutorials").glob("*/start.json")):
        found.append(
            Source(id=f"sample-tutorial-{start.parent.name}", origin="sample", document=json.loads(start.read_text()))
        )
    return found


def project(server: HttpServer, name: str) -> Source:
    """One of the user's own projects (owner/slug), read with their token."""
    if not re.fullmatch(r"[A-Za-z0-9-]+/[A-Za-z0-9-]+(@[A-Za-z0-9._/-]+)?", name):
        raise ValueError(f"not owner/slug: {name}")
    document = server.export_document(name)
    return Source(id="project-" + name.replace("/", "-").replace("@", "-"), origin="project", document=document)


def synthetic(count: int, seed: int) -> list[Source]:
    return [
        Source(id=s.id, origin="synthetic", sysml=s.sysml, ja=s.ja, en=s.en, names=s.names)
        for s in synth.make_many(count, seed)
    ]


def save(data: Path, sources: list[Source]) -> None:
    for source in sources:
        path = data / "sources" / source.origin / f"{source.id}.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(asdict(source), ensure_ascii=False, indent=1), encoding="utf-8")


def load_all(data: Path) -> list[Source]:
    found = []
    for path in sorted((data / "sources").glob("*/*.json")):
        found.append(Source(**json.loads(path.read_text(encoding="utf-8"))))
    return found
