#!/usr/bin/env bash
# Everything that runs on the Mac for a local model, in one place
# (docs/design/local-llm.md, 23a, 23c and 23d):
#
#   check         what is needed is there (Ollama, the development stack, a token, llama-quantize, ...)
#   setup         Python environments for MLX-LM and llama.cpp's converter, and architecttree-link
#   eval-base     23a: evaluate the base model as Ollama serves it
#   data          23c: make the training data (make data)
#   train         23d: train a LoRA adapter with MLX-LM
#   fuse          merge the adapter into the model (and give experts their Hugging Face names)
#   gguf          convert the trained model and the untrained one the same way, quantize, ollama create
#   eval-trained  evaluate both
#   compare       a table of the three evaluations: compare.md
#
#   ./mac.sh                 every step not done yet, in order (a step done is not run again)
#   ./mac.sh train           one step, again even if done
#   ./mac.sh --from train    from that step on, again
#   ./mac.sh status          which steps are done
#
# Settings come from the environment, or from ~/architecttree-llm/config.env
# (KEY=value lines, read first). See README.md, "Train a model".
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
SDK=$(cd "$HERE/.." && pwd)
LLM_HOME=${LLM_HOME:-$HOME/architecttree-llm}
CONFIG=${CONFIG:-$LLM_HOME/config.env}
if [ -f "$CONFIG" ]; then
  set -a
  # shellcheck disable=SC1090
  . "$CONFIG"
  set +a
fi

# The model trained (Hugging Face, 16-bit safetensors) and the same model on
# Ollama: its chat template is reused and it is the first evaluation.
BASE_HF=${BASE_HF:-Qwen/Qwen3-30B-A3B-Instruct-2507}
BASE_OLLAMA=${BASE_OLLAMA:-qwen3:30b}
# The Ollama names of the results: $NAME (trained) and $NAME-base (untrained,
# converted the same way, so the comparison is fair).
NAME=${NAME:-architecttree-qwen3-30b}
RUN=${RUN:-$LLM_HOME/runs/$NAME}
DATA=${DATA:-$LLM_HOME/data}
SERVER=${SERVER:-http://localhost:5173}
QUANT=${QUANT:-Q4_K_M}
NUM_CTX=${NUM_CTX:-32768}
# Extra options: of architecttree-link eval (e.g. "--lang ja,en --repeat 3"),
# of prepare (e.g. "--max-iters 500 --rank 8"), of make data (e.g.
# "SYNTHETIC=1000").
EVAL_ARGS=${EVAL_ARGS:-}
PREPARE_ARGS=${PREPARE_ARGS:-}
DATA_ARGS=${DATA_ARGS:-}
# Whether to also make and evaluate $NAME-base (1) or compare with
# $BASE_OLLAMA only (0).
CONTROL=${CONTROL:-1}
KEEP_BF16=${KEEP_BF16:-0}
MLX_LM_VERSION=${MLX_LM_VERSION:-0.32.2}
LLAMA_CPP_TAG=${LLAMA_CPP_TAG:-b13689}
VENV=${VENV:-$LLM_HOME/venv}
VENV_GGUF=${VENV_GGUF:-$LLM_HOME/venv-gguf}
LLAMA_CPP=${LLAMA_CPP:-$LLM_HOME/tools/llama.cpp}
LLAMA_QUANTIZE=${LLAMA_QUANTIZE:-llama-quantize}
LINK=${LINK:-}
PYTHON=${PYTHON:-python3}

STEPS=(check setup eval-base data train fuse gguf eval-trained compare)

say() { printf '\n== %s\n' "$*" >&2; }
die() { printf 'mac.sh: %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }
# llm PYTHON ARGS...: python3 -m architecttree_llm with this folder's package.
llm() { PYTHONPATH="$HERE${PYTHONPATH:+:$PYTHONPATH}" "$1" -m architecttree_llm --data "$DATA" "${@:2}"; }
stamp() { echo "$RUN/.done-$1"; }

link_bin() {
  if [ -n "$LINK" ]; then echo "$LINK"
  elif have architecttree-link; then command -v architecttree-link
  else echo "$SDK/target/release/architecttree-link"
  fi
}

step_check() {
  local bad=0
  if [ "$(uname -s)" != Darwin ] || [ "$(uname -m)" != arm64 ]; then
    [ "${ALLOW_NOT_MAC:-0}" = 1 ] || { echo "- MLX needs a Mac with Apple silicon"; bad=1; }
  fi
  have ollama || { echo "- Ollama: install it from https://ollama.com/download"; bad=1; }
  if have ollama && ! ollama list >/dev/null 2>&1; then echo "- Ollama is installed but not running: open the app"; bad=1; fi
  have "$PYTHON" && "$PYTHON" -c 'import sys; sys.exit(sys.version_info < (3, 11))' ||
    { echo "- Python 3.11 or later ($PYTHON): brew install python@3.12"; bad=1; }
  have git || { echo "- git: xcode-select --install"; bad=1; }
  have "$LLAMA_QUANTIZE" || { echo "- llama-quantize: brew install llama.cpp"; bad=1; }
  [ -n "${ARCHITECTTREE_TOKEN:-}" ] ||
    { echo "- ARCHITECTTREE_TOKEN: a personal access token (write scope) of $SERVER (Settings → Access tokens)"; bad=1; }
  curl -fsS -o /dev/null "$SERVER/api/v1/mcp/prompts/sysml-v2-guide/" ||
    { echo "- $SERVER does not answer: start the development stack (docker compose up in the repository)"; bad=1; }
  [ -x "$(link_bin)" ] || have cargo ||
    { echo "- architecttree-link: install Rust (https://rustup.rs) to build it, or set LINK"; bad=1; }
  local free_gb
  free_gb=$(df -Pk "$HOME" | awk 'NR==2 {print int($4 / 1048576)}')
  if [ "${free_gb:-0}" -lt 250 ]; then
    echo "- only ${free_gb} GB free: the model, the fused copy and the GGUF files take about 250 GB"
    [ "${ALLOW_LOW_DISK:-0}" = 1 ] || bad=1
  fi
  if have sysctl; then
    local mem wired
    mem=$(sysctl -n hw.memsize 2>/dev/null || echo 0)
    wired=$(sysctl -n iogpu.wired_limit_mb 2>/dev/null || echo 0)
    echo "  memory $((mem / 1073741824)) GB, GPU limit ${wired} MB (0 = macOS default, about 3/4)."
    echo "  If training runs out of memory: sudo sysctl iogpu.wired_limit_mb=110000 (until restart)."
  fi
  [ "$bad" = 0 ] || die "fix the above, then run ./mac.sh again"
  echo "  base $BASE_HF (Ollama: $BASE_OLLAMA) → $NAME, data $DATA, run $RUN"
}

step_setup() {
  mkdir -p "$LLM_HOME/tools"
  if [ ! -x "$VENV/bin/mlx_lm.lora" ]; then
    "$PYTHON" -m venv "$VENV"
    "$VENV/bin/pip" install --upgrade pip
  fi
  "$VENV/bin/pip" install "mlx-lm==$MLX_LM_VERSION"
  if [ ! -d "$LLAMA_CPP/.git" ]; then
    git clone --depth 1 --branch "$LLAMA_CPP_TAG" https://github.com/ggml-org/llama.cpp "$LLAMA_CPP"
  elif [ "$(git -C "$LLAMA_CPP" describe --tags 2>/dev/null)" != "$LLAMA_CPP_TAG" ]; then
    git -C "$LLAMA_CPP" fetch --depth 1 origin tag "$LLAMA_CPP_TAG"
    git -C "$LLAMA_CPP" checkout -q "$LLAMA_CPP_TAG"
  fi
  # The converter wants torch and its own transformers: a separate environment.
  [ -x "$VENV_GGUF/bin/python" ] || "$PYTHON" -m venv "$VENV_GGUF"
  "$VENV_GGUF/bin/pip" install -r "$LLAMA_CPP/requirements/requirements-convert_hf_to_gguf.txt"
  if [ ! -x "$(link_bin)" ]; then
    cargo build --release --manifest-path "$SDK/Cargo.toml" -p architecttree-link
  fi
}

# eval LABEL MODEL: architecttree-link eval into $RUN/eval/LABEL.
run_eval() {
  local out="$RUN/eval/$1"
  rm -rf "$out"
  # shellcheck disable=SC2086
  "$(link_bin)" eval --model "$2" --server "$SERVER" --num-ctx "$NUM_CTX" --out "$out" $EVAL_ARGS
  echo "  → $out/report.md"
}

step_eval_base() {
  ollama show "$BASE_OLLAMA" >/dev/null 2>&1 || ollama pull "$BASE_OLLAMA"
  run_eval ollama "$BASE_OLLAMA"
}

step_data() {
  # shellcheck disable=SC2086
  make -C "$HERE" data PYTHON="$PYTHON" DATA="$DATA" SERVER="$SERVER" $DATA_ARGS
}

step_train() {
  rm -rf "$RUN/adapters"
  # shellcheck disable=SC2086
  llm "$VENV/bin/python" prepare --model "$BASE_HF" --out "$RUN/train-data" --adapters "$RUN/adapters" $PREPARE_ARGS
  "$VENV/bin/mlx_lm.lora" -c "$RUN/train-data/lora.yaml" 2>&1 | tee "$RUN/train.log"
  if [ -s "$RUN/train-data/test.jsonl" ]; then
    "$VENV/bin/mlx_lm.lora" --model "$BASE_HF" --adapter-path "$RUN/adapters" --data "$RUN/train-data" --test \
      2>&1 | tee "$RUN/test.log"
  fi
}

step_fuse() {
  rm -rf "$RUN/fused"
  "$VENV/bin/mlx_lm.fuse" --model "$BASE_HF" --adapter-path "$RUN/adapters" --save-path "$RUN/fused"
  PYTHONPATH="$HERE" "$VENV/bin/python" -m architecttree_llm.hf_names "$RUN/fused"
}

# to_ollama LABEL SOURCE_DIR OLLAMA_NAME: HF safetensors → GGUF → quantized →
# ollama create with the base model's template.
to_ollama() {
  local label=$1 src=$2 name=$3 dir="$RUN/gguf"
  mkdir -p "$dir"
  "$VENV_GGUF/bin/python" "$LLAMA_CPP/convert_hf_to_gguf.py" "$src" --outtype bf16 --outfile "$dir/$label-bf16.gguf"
  "$LLAMA_QUANTIZE" "$dir/$label-bf16.gguf" "$dir/$label-$QUANT.gguf" "$QUANT"
  [ "$KEEP_BF16" = 1 ] || rm -f "$dir/$label-bf16.gguf"
  llm "$PYTHON" modelfile --base "$RUN/base.Modelfile" --gguf "$dir/$label-$QUANT.gguf" --num-ctx "$NUM_CTX" \
    --note "$label: $BASE_HF via mac.sh ($(date -u +%Y-%m-%dT%H:%MZ)); template from $BASE_OLLAMA" \
    --out "$dir/$label.Modelfile"
  ollama create "$name" -f "$dir/$label.Modelfile"
}

step_gguf() {
  ollama show "$BASE_OLLAMA" >/dev/null 2>&1 || ollama pull "$BASE_OLLAMA"
  ollama show --modelfile "$BASE_OLLAMA" >"$RUN/base.Modelfile"
  to_ollama trained "$RUN/fused" "$NAME"
  if [ "$CONTROL" = 1 ]; then
    local snapshot
    snapshot=$("$VENV/bin/python" -c 'import sys; from huggingface_hub import snapshot_download; print(snapshot_download(sys.argv[1]))' "$BASE_HF")
    to_ollama base "$snapshot" "$NAME-base"
  fi
}

step_eval_trained() {
  if [ "$CONTROL" = 1 ]; then run_eval base "$NAME-base"; fi
  run_eval trained "$NAME"
}

step_compare() {
  local reports=("$BASE_OLLAMA=$RUN/eval/ollama")
  if [ "$CONTROL" = 1 ]; then reports+=("$NAME-base=$RUN/eval/base"); fi
  reports+=("$NAME=$RUN/eval/trained")
  llm "$PYTHON" compare "${reports[@]}" --out "$RUN/compare.md"
  echo "  → $RUN/compare.md"
}

run_step() {
  say "$1"
  mkdir -p "$RUN"
  rm -f "$(stamp "$1")"
  "step_${1//-/_}"
  date -u +%Y-%m-%dT%H:%M:%SZ >"$(stamp "$1")"
}

known() { local s; for s in "${STEPS[@]}"; do [ "$s" = "$1" ] && return 0; done; return 1; }

main() {
  case "${1:-all}" in
    all)
      for s in "${STEPS[@]}"; do
        if [ "$s" != check ] && [ -f "$(stamp "$s")" ]; then
          echo "== $s: done $(cat "$(stamp "$s")")" >&2
        else
          run_step "$s"
        fi
      done ;;
    --from)
      known "${2:-}" || die "--from: one of ${STEPS[*]}"
      local on=0
      for s in "${STEPS[@]}"; do
        [ "$s" = "$2" ] && on=1
        if [ "$s" = check ] || [ "$on" = 1 ]; then run_step "$s"; fi
      done ;;
    status)
      for s in "${STEPS[@]}"; do
        if [ -f "$(stamp "$s")" ]; then echo "$s: done $(cat "$(stamp "$s")")"; else echo "$s: -"; fi
      done ;;
    -h|--help|help) sed -n '2,22p' "$0" | sed 's/^# \{0,1\}//' ;;
    *)
      known "$1" || die "unknown step $1 (one of ${STEPS[*]}, status, --from STEP)"
      run_step "$1" ;;
  esac
  say "done"
}

main "$@"
