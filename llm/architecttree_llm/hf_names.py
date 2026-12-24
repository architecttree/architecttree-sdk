"""Giving a fused mixture-of-experts model back the tensor names of
Hugging Face, so llama.cpp's converter can read it (23d).

MLX-LM keeps the experts of a layer stacked in one tensor
(`model.layers.3.mlp.switch_mlp.gate_proj.weight`, shape [experts, out,
in]), and mlx_lm.fuse saves them that way. llama.cpp's converter wants one
tensor an expert, named as the original model names it
(`model.layers.3.mlp.experts.0.gate_proj.weight`). Dense models need
nothing (MLX keeps their names).

The renaming is plain (`unstack_plan`, tested without a Mac); reading and
writing the safetensors files uses MLX (`rewrite`, on the Mac only).
"""

from __future__ import annotations

import json
import re
from pathlib import Path

# The Qwen family (qwen2_moe, qwen3_moe): switch_mlp.<proj> → experts.<n>.<proj>.
STACKED = re.compile(r"^(?P<prefix>.*\.mlp)\.switch_mlp\.(?P<proj>gate_proj|up_proj|down_proj)\.(?P<kind>weight|bias)$")


class Unsupported(ValueError):
    pass


def unstack_plan(name: str, shape: tuple[int, ...]) -> list[tuple[str, int]] | None:
    """For a stacked tensor, the name of each expert's tensor with its index
    along the first axis; None for a tensor kept as it is."""
    m = STACKED.match(name)
    if not m:
        if ".switch_mlp." in name:
            raise Unsupported(f"{name}: a stacked expert tensor this converter step does not know")
        return None
    if len(shape) < 2:
        raise Unsupported(f"{name}: shape {shape} is not [experts, ...]")
    prefix, proj, kind = m.group("prefix"), m.group("proj"), m.group("kind")
    return [(f"{prefix}.experts.{e}.{proj}.{kind}", e) for e in range(shape[0])]


def needs_rewrite(names: list[str]) -> bool:
    return any(".switch_mlp." in n for n in names)


def new_index(weight_map: dict[str, str], plans: dict[str, list[tuple[str, int]]]) -> dict[str, str]:
    """model.safetensors.index.json's weight_map after the renaming: each
    expert's tensor stays in the file its stack was in."""
    out: dict[str, str] = {}
    for name, file in weight_map.items():
        plan = plans.get(name)
        if plan is None:
            out[name] = file
        else:
            for new, _ in plan:
                out[new] = file
    return dict(sorted(out.items()))


def rewrite(model_dir: Path) -> int:  # pragma: no cover (needs MLX, on the Mac)
    """Rewrites the safetensors files of `model_dir` in place; returns how
    many stacked tensors were split."""
    import mlx.core as mx

    files = sorted(model_dir.glob("*.safetensors"))
    split = 0
    plans: dict[str, list[tuple[str, int]]] = {}
    for file in files:
        tensors = mx.load(str(file))
        if not needs_rewrite(list(tensors)):
            continue
        out = {}
        for name, value in tensors.items():
            plan = unstack_plan(name, tuple(value.shape))
            if plan is None:
                out[name] = value
                continue
            plans[name] = plan
            split += 1
            for new, e in plan:
                out[new] = value[e]
        mx.save_safetensors(str(file), out, metadata={"format": "pt"})
    index = model_dir / "model.safetensors.index.json"
    if plans and index.exists():
        data = json.loads(index.read_text(encoding="utf-8"))
        data["weight_map"] = new_index(data.get("weight_map", {}), plans)
        index.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    return split


def main(argv: list[str] | None = None) -> int:  # pragma: no cover
    import sys

    args = argv if argv is not None else sys.argv[1:]
    if len(args) != 1:
        print("python -m architecttree_llm.hf_names MODEL_DIR", file=sys.stderr)
        return 2
    try:
        n = rewrite(Path(args[0]))
    except Unsupported as e:
        print(f"hf_names: {e}", file=sys.stderr)
        return 1
    print(f"hf_names: split {n} stacked expert tensor(s) in {args[0]}", file=sys.stderr)
    return 0


if __name__ == "__main__":  # pragma: no cover
    raise SystemExit(main())
