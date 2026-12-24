# Training data for a local model

Scripts that make training data for a language model on your own machine
(Ollama, MLX-LM) that works ArchitectTree models through the server's MCP.
They are the third step of the plan for local models
([docs/design/local-llm.md](https://github.com/architecttree/architecttree/blob/main/docs/design/local-llm.md)):
first measure a model with `architecttree-link eval` (`../link`), and train
only if that is not good enough.

Python 3.11 or later, nothing to install for the data (training installs
MLX-LM and llama.cpp's converter in their own environments). The data stays on your machine
(by default `~/architecttree-llm/data/`): never commit it or upload it.

## What goes in

- **Samples**: the tutorials' start models and the `/playground` sample,
  read from the ArchitectTree repository (`--repo`, found by itself when
  this folder is inside it).
- **Your own projects**, one by one with `--project owner/slug`, read with
  your personal access token.
- **Synthetic models**: parts of robots, appliances, cars, drones and
  factory lines put together from word lists by a seeded generator, with
  ports, attributes, connections, and sometimes requirements, states,
  actions and a use case.

What never goes in: **other people's projects** (public or not: they did
not agree), and **output of Claude** (Anthropic's terms forbid using it to
build competing models). Requests are reworded only by a local model whose
license allows training on its output.

## How an example is made

From each model come tasks of these kinds: add back a part, port or
attribute that was deleted before the conversation, rename a definition,
delete a usage, change a multiplicity, add part defs with `import_sysml`,
answer which parts or ports a definition has, and (synthetic models) build
the whole model from a description as SysML text.

Each task runs on a **local server**: a fresh project gets the model, the
tool calls are made one by one (`read_model`, then `edit_model` or
`import_sysml`, then `validate_model`), and their real results are
recorded. A task is kept only when every call succeeded, `validate_model`
reports no errors and the model ends as asked (questions: the model does
not change). Each kept task gives one example in Japanese and one in
English, with the same system message (the guide `sysml-v2-guide`), tools
(the profile `modeling`) and cut of long results as the agent's
conversation loop, so the model learns what it will see.

Examples like the evaluation set (`../link/evals/*.toml`) are dropped: the
same request, or names that overlap an eval case's by half or more. A
source model's examples all go to the same one of train, valid and test.

## Use it

On the development stack (`docker compose up` in the repository: no
quotas, and the projects made stay on your machine):

```sh
cd sdk/llm
export ARCHITECTTREE_TOKEN=atp_...        # a token of the local server, write scope
make data                                 # samples + 500 synthetic models → train/valid/test.jsonl
make data SYNTHETIC=2000 PROJECTS="me/robot me/drone" \
  ARCHITECTTREE_SOURCE_TOKEN=atp_...      # more, with two of your projects from architecttree.com
make paraphrase MODEL=qwen3:30b && make split   # optional: one rewording of each request
make stats                                # what was made, why tasks were rejected
```

A source model takes a few seconds (7 tasks, each in its own project):
100 synthetic models made 1,500 examples in about 4 minutes on a debug
build of the server.

Or step by step:

| Command | |
|---|---|
| `python3 -m architecttree_llm sources --samples --synthetic N [--project owner/slug]` | Saves the models in `sources/` |
| `python3 -m architecttree_llm build [--server URL] [--tasks-per-source 6]` | Runs the tasks, appends to `examples.jsonl` (and `rejected.jsonl`); run again to go on, `--fresh` to start over |
| `python3 -m architecttree_llm paraphrase --model NAME` | Rewords each request once (`--variants N`) into `paraphrased.jsonl`; a rewording that loses a name or number is dropped |
| `python3 -m architecttree_llm split [--valid 0.05 --test 0.05]` | Writes `train.jsonl`, `valid.jsonl`, `test.jsonl` |
| `python3 -m architecttree_llm stats` | Counts by origin, kind and language, and the reasons for rejections |

`--data DIR` (or `ARCHITECTTREE_LLM_DATA`) moves the data. Each task makes a
project named `llm-<run>-<n>` on the local server: start the development
stack's database afresh (`docker compose down -v`) to drop them.

## The format

`train.jsonl` and the others are MLX-LM's `tools` format, one example a
line:

```json
{"messages": [
  {"role": "system", "content": "You are a modeling assistant for ArchitectTree ..."},
  {"role": "user", "content": "Robot に Battery 型の part battery を足してください。"},
  {"role": "assistant", "content": "", "tool_calls": [{"id": "call_1", "type": "function",
    "function": {"name": "read_model", "arguments": {"project": "me/llm-…", "format": "sysml"}}}]},
  {"role": "tool", "tool_call_id": "call_1", "name": "read_model", "content": "// me/llm-… version 2\n..."},
  ...
  {"role": "assistant", "content": "Robot に part battery : Battery を足しました。..."}],
 "tools": [{"type": "function", "function": {"name": "read_model", "description": "...", "parameters": {...}}}, ...]}
```

Tool-call arguments are JSON objects; `split --arguments string` writes
them as JSON text for chat templates that want that.

## Train a model

`mac.sh` is everything that runs on the Mac, in order (step 4 of the plan,
with the evaluation of step 1 and the data above):

| Step | What it does |
|---|---|
| `check` | Ollama is running, the development stack answers, `ARCHITECTTREE_TOKEN` is set, `llama-quantize` is there, about 250 GB are free |
| `setup` | Python environments in `~/architecttree-llm/`: `venv` (MLX-LM) and `venv-gguf` (llama.cpp's converter, cloned at a fixed tag); builds `architecttree-link` if it is not installed |
| `eval-base` | `architecttree-link eval` of the base model as Ollama serves it (`BASE_OLLAMA`) |
| `data` | `make data` (above) |
| `train` | Leaves out examples longer than `max_seq_length` (counted with the model's own chat template), writes `lora.yaml`, runs `mlx_lm.lora`, then its test loss |
| `fuse` | `mlx_lm.fuse`, then gives stacked experts back their Hugging Face names (llama.cpp reads only those) |
| `gguf` | The trained model **and the untrained one** go the same way: GGUF (bf16) → `llama-quantize` (`Q4_K_M`) → `ollama create` with the base model's chat template and `num_ctx` 32768. They are `NAME` and `NAME-base` |
| `eval-trained` | `architecttree-link eval` of both |
| `compare` | `compare.md`: the three evaluations side by side, and whether the trained one passes more than the untrained one |

```sh
brew install llama.cpp                    # for llama-quantize
docker compose up -d                      # in the repository: the development stack
export ARCHITECTTREE_TOKEN=atp_...        # a token of the local server, write scope
cd sdk/llm
./mac.sh                                  # every step not done yet; run it again after a stop to go on
./mac.sh status                           # which steps are done
./mac.sh train                            # one step again
./mac.sh --from gguf                      # from a step on
```

Untrained and trained are converted and quantized the same way, so a
difference comes from the training, not from Ollama's own quantization of
`BASE_OLLAMA`. Adopt the trained model only if it passes more; otherwise
look at the data (`make stats`, the failures in `report.md`).

Settings, from the environment or `~/architecttree-llm/config.env`
(`KEY=value` lines):

| | Default | |
|---|---|---|
| `BASE_HF` | `Qwen/Qwen3-30B-A3B-Instruct-2507` | The model trained: Hugging Face, 16-bit (about 61 GB to download) |
| `BASE_OLLAMA` | `qwen3:30b` | The same model on Ollama: the first evaluation and the chat template. Pick the tag of the same model as `BASE_HF` |
| `NAME` | `architecttree-qwen3-30b` | The Ollama names of the results (`NAME`, `NAME-base`); also the run's folder `~/architecttree-llm/runs/NAME/` |
| `PREPARE_ARGS` | | Training settings: `--max-iters 2000`, `--epochs 1`, `--rank 16`, `--num-layers 16`, `--learning-rate 1e-5`, `--max-seq-length 16384`, `--batch-size 1`, `--grad-accumulation-steps 4`, `--limit N` (first N examples) |
| `EVAL_ARGS` | | For `architecttree-link eval`, e.g. `--lang ja,en --repeat 3` |
| `DATA_ARGS` | | For `make data`, e.g. `SYNTHETIC=1000 PROJECTS="me/robot"` |
| `QUANT` | `Q4_K_M` | `Q8_0` is closer to the 16-bit model and twice the size |
| `CONTROL` | `1` | `0`: do not make `NAME-base` (compares with `BASE_OLLAMA` only; saves a conversion) |
| `SERVER` | `http://localhost:5173` | The server the data is made and the evaluation runs on |

A first, short run to see that every step works:
`PREPARE_ARGS="--max-iters 50" DATA_ARGS="SYNTHETIC=20" NAME=at-try ./mac.sh`.

If training runs out of memory, give the GPU more of it
(`sudo sysctl iogpu.wired_limit_mb=110000`, until restart), or lower
`--max-seq-length` (longer examples are left out) or `--num-layers`.

Paste `compare.md` and the `report.md` files into the issue: their numbers
go into the help's accuracy table (`frontend/src/help/local-llm/results.ts`).

## Tests

```sh
make check     # python3 -m unittest discover -s tests, with a fake server,
               # and mac.sh with stand-ins for MLX-LM, llama.cpp, Ollama and the agent
```
