# Training data for a local model (docs/design/local-llm.md, 23c), and
# training it (23d, mac.sh).
# Needs Python 3.11+ and a local ArchitectTree server (the development stack,
# `docker compose up`, at http://localhost:5173) with a personal access token
# of it in ARCHITECTTREE_TOKEN. See README.md.

PYTHON ?= python3
DATA ?= $(HOME)/architecttree-llm/data
SERVER ?= http://localhost:5173
SYNTHETIC ?= 500
SEED ?= 1
# Your own projects to add, owner/slug separated by spaces (read from
# SOURCE_SERVER with ARCHITECTTREE_SOURCE_TOKEN).
PROJECTS ?=
SOURCE_SERVER ?= https://architecttree.com
# A model on Ollama for `make paraphrase`, whose license allows training on
# its output.
MODEL ?=

RUN = $(PYTHON) -m architecttree_llm --data $(DATA)

.PHONY: data sources build paraphrase split stats check mac train ollama compare

data: sources build split stats

sources:
	$(RUN) sources --samples --synthetic $(SYNTHETIC) --seed $(SEED) \
		$(foreach p,$(PROJECTS),--project $(p)) --source-server $(SOURCE_SERVER)

build:
	$(RUN) build --server $(SERVER) --seed $(SEED)

paraphrase:
	@test -n "$(MODEL)" || { echo "make paraphrase MODEL=qwen3:30b"; exit 2; }
	$(RUN) paraphrase --model $(MODEL)

split:
	$(RUN) split

stats:
	$(RUN) stats

check:
	$(PYTHON) -m unittest discover -s tests

# Training (23d) and everything on the Mac in order: see mac.sh and README.md
# "Train a model". `make mac` = evaluate the base model, make the data,
# train, put the result on Ollama, evaluate and compare.
mac:
	./mac.sh

train:
	./mac.sh train

ollama:
	./mac.sh fuse && ./mac.sh gguf

compare:
	./mac.sh compare
