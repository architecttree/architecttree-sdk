# ArchitectTree generator SDK

[ArchitectTree](https://architecttree.com) edits SysML v2 models on the web.
Code generators read a model and write files: ROS 2 nodes, launch files, IDL,
documents. This is their SDK and command line tool. The manual's page
[Code generators](https://architecttree.com/help/code-generators) explains how
to write and register them.

Template generators (Tera) run on the server and with the CLI; WASM
generators never run on the server: the browser and the CLI run them, in a
sandbox.

- `cli`: **`architecttree-gen`**. Template generators render with the same
  code as the server (`generator-core`); WASM generators run in wasmtime with
  no files, no network and no environment, for 30 seconds and 1 GB at most.
- `generator-core`: reading generator packs and rendering templates, shared
  with the ArchitectTree server.
- `rust/architecttree-generator`: write a WASM generator in Rust (the model as
  Rust types, name conversions, `Output`, `export!`).
- `rust/examples/parts-readme`: an example WASM generator.
- `wit/generator.wit`: the world a WASM generator exports
  (`architecttree:generator/generator`: `describe` and `generate`).
- `rust/architecttree-behavior`: write a behavior in Rust, the code of a part
  in a simulation (`Behavior`, `behavior!`); `rust/examples/gain` is an
  example and `wit/behavior.wit` its world (`architecttree:behavior/behavior`:
  `init` and `step`).
- `generation-model.schema.json`: the JSON every generator reads.
- `link`: **`architecttree-link`**, the agent that connects the editor in
  your browser to the ROS 2 system on your machine ([link/README.md](link/README.md)).
- `llm`: scripts (Python) that make training data for a local model that
  works ArchitectTree models with the server's tools ([llm/README.md](llm/README.md)).

## Install the CLI

Download it for Linux, macOS or Windows from the
[releases](https://github.com/architecttree/architecttree-sdk/releases), or
build it:

```sh
cargo install --git https://github.com/architecttree/architecttree-sdk architecttree-gen
```

## Use it

```sh
export ARCHITECTTREE_TOKEN=atp_...   # a personal access token, for what is not public
architecttree-gen run acme/my-gen@1.0.0 --project acme/robot --root <element id> --into .
architecttree-gen run ./my-gen --model generation-model.json   # a pack folder, a .zip or a .wasm
architecttree-gen test ./my-gen [--update]                     # snapshot tests in tests/
architecttree-gen publish ./my-gen --owner acme                # needs a token that may write
echo '{"t": 0.1, "inputs": {"received": [{"port": "in", "value": 2}]}}' \
  | architecttree-gen step ./gain --option gain=3                # try a behavior
```

## Write a WASM generator in Rust

```sh
rustup target add wasm32-wasip2
cargo new --lib my-gen && cd my-gen
cargo add --git https://github.com/architecttree/architecttree-sdk architecttree-generator
cargo add serde_json
# Cargo.toml: [lib] crate-type = ["cdylib"]
cargo build --release --target wasm32-wasip2
```

See `rust/examples/parts-readme`, and zip its `architecttree-generator.toml`
with the `.wasm` as `generator.wasm` to register it.

## Write a behavior in Rust

A behavior is the code of a part def (or calc def, action def) in a
simulation: the model names it with
`@Implementation { component = "acme/gain"; version = "0.1.0"; }`. The
browser runs it in a sandbox while the simulation runs: `init` once with the
options, then `step` for every signal the part receives, each at most 100 ms.
It never runs on the server.

```sh
cargo new --lib my-behavior && cd my-behavior
cargo add --git https://github.com/architecttree/architecttree-sdk architecttree-behavior
cargo add serde_json
# Cargo.toml: [lib] crate-type = ["cdylib"]
cargo build --release --target wasm32-wasip2
```

See `rust/examples/gain`: its `architecttree-generator.toml` has
`kind = "behavior"`; zip it with the `.wasm` as `behavior.wasm` (or publish
the folder) to register it.

## Contributing

This repository is a copy of the SDK in ArchitectTree's own (private)
repository, updated from there; please report problems with
[ArchitectTree's 「管理人に報告」](https://architecttree.com) or in this
repository's discussions.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
