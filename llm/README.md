# Training data for a local model

Scripts that make training data for a language model on your own machine
(Ollama, MLX-LM) that works ArchitectTree models through the server's MCP.
They are the third step of the plan for local models
([docs/design/local-llm.md](https://github.com/architecttree/architecttree/blob/main/docs/design/local-llm.md)):
first measure a model with `architecttree-link eval` (`../link`), and train
only if that is not good enough.

Python 3.11 or later, nothing to install. The data stays on your machine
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

## Tests

```sh
make check     # python3 -m unittest discover -s tests, with a fake server
```
