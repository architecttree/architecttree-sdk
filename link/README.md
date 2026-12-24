# architecttree-link

Connects the [ArchitectTree](https://architecttree.com) editor in your browser
to the ROS 2 and OpenRTM-aist systems running on your machine: the editor
shows the running nodes, components and topics against your SysML v2 model, live values, and (later) runs
simulations next to the real system.

A browser cannot speak DDS, so this small program does, with
[rustorb-dds](https://github.com/rustorb/rustorb-dds), and talks with the
browser over a WebSocket on `ws://127.0.0.1:7447`. Nothing goes through the
ArchitectTree server: the data of your robot stays on your machine. It needs no
ROS 2 installation (it speaks DDS itself), but uses the `.msg` files of one
when `AMENT_PREFIX_PATH` is set.

## Install

Download it for Linux, macOS or Windows from the
[releases](https://github.com/architecttree/architecttree-sdk/releases), or
build it:

```sh
cargo install --git https://github.com/architecttree/architecttree-sdk architecttree-link
```

## Run

```sh
source /opt/ros/jazzy/setup.bash   # optional: for the .msg files of ROS 2
architecttree-link                 # read-only, ROS_DOMAIN_ID or domain 0
```

Then connect from the editor. The first time, the agent prints a six-digit
code; enter it in the browser. The browser keeps a token, so the next
connections need no code.

| Option | |
|---|---|
| `--domain N` | The ROS 2 domain (default: `ROS_DOMAIN_ID`, else 0) |
| `--allow-write` | Let the browser publish, call services and set parameters |
| `--write-topic NAME` | Let it write to this topic, service or node only (repeatable) |
| `--naming HOST:PORT` | Also OpenRTM-aist: the RT components of this naming service (such as `localhost:2809`) |
| `--rtm-host HOST` | The address the components reach the agent at, when they run on another machine (default `127.0.0.1`) |
| `--msg-dir DIR` | More `.msg` / `.srv` files (repeatable); the editor also sends the types of the model |
| `--record-dir DIR` | Where recordings go and are read from (default `~/architecttree-recordings`) |
| `--server URL` | The ArchitectTree server `compare_model` reads models from (default `https://architecttree.com`) |
| `--port N` | Another port than 7447 |
| `--origin URL` | Another site that may connect (repeatable) |
| `architecttree-link tokens` | The paired browsers; `tokens revoke <id>` or `tokens revoke all` |

The same settings can go in `~/.config/architecttree-link/config.toml`
(`port`, `domain`, `allow-write`, `write-topics`, `msg-dirs`, `origins`,
`naming`, `rtm-host`, `record-dir`, `server`).

### Recordings

The editor can have the agent record topics and ports to an
[MCAP](https://mcap.dev) file in `~/architecttree-recordings` (nothing is
sent to the server), and replay it later. ROS 2 topics are written as
`ros2 bag record -s mcap` writes them (CDR with `ros2msg` definitions), so
`ros2 bag play` and Foxglove read the files; OpenRTM-aist ports are written
as JSON. To replay a bag recorded by rosbag2, put its folder (or its `.mcap`
file) in the folder of recordings; types the machine does not have are
read from the definitions in the file.

### OpenRTM-aist

With `--naming`, the agent also lists the RT components bound in the naming
service (their state, ports and active configuration set). To watch an out
port it makes a connector to the port (`corba_cdr`, push, `new`) that sends
the data to an in port of its own, and removes it when the browser stops
watching; writing to an in port (with `--allow-write`) makes one connector
and keeps it. The data types of `BasicDataType.idl` (`TimedLong`,
`TimedDoubleSeq`...) and the usual ones of `ExtendedDataTypes.idl`
(`TimedPose2D`, `TimedVelocity2D`, `TimedPose3D`...) are shown as values;
other types as their size only. Configuration parameters are read, and set
with write access, through the editor.

## Use it from Claude (MCP)

`architecttree-link mcp` runs the agent as a local MCP server on stdin and
stdout instead of the WebSocket, so that Claude Code, Claude Desktop or
another MCP client on this machine can look at the running system. It takes
the same options and settings file; there is no browser and no pairing.

```sh
claude mcp add architecttree-link -- architecttree-link mcp --naming localhost:2809
```

or, in Claude Desktop's `claude_desktop_config.json`:

```json
{ "mcpServers": { "architecttree-link": {
    "command": "architecttree-link", "args": ["mcp"] } } }
```

| Tool | |
|---|---|
| `graph` | ROS 2 nodes, topics and services; OpenRTM-aist components, their state and ports |
| `echo` | A few messages of a topic or data port (at most 20, waiting at most 10 seconds) |
| `rate` | How often a topic or port gets messages (Hz, average size) |
| `get_parameters` | Parameters of a node, or a component's active configuration set |
| `set_parameters` | Sets them (needs write access) |
| `call_service` | Calls a service (read-only services always, others need write access) |
| `publish` | Publishes on a topic or writes to an in port (needs write access) |
| `compare_model` | Compares a system of an ArchitectTree project (`owner/slug`) with what runs: which parts run, which do not, missing topics or ports, other types, nodes not in the model |

`compare_model` reads the project from `--server` (default
`https://architecttree.com`, or `server` in the settings file), with the
personal access token in `ARCHITECTTREE_TOKEN` for a project that is not
public, and matches it by the same rules as the editor's 実行 tab.

Name OpenRTM-aist ports as `component path:port` (such as
`localhost.host_cxt/Talker0.rtc:Talker0.out`) and components by their path.
It is read-only like the WebSocket: start it with `--allow-write`, or
`--write-topic NAME`, before letting Claude write. Only the protocol goes to
stdout; messages for you go to stderr.

## Measure a local model (Ollama)

`architecttree-link eval` measures how well a language model on your own
machine ([Ollama](https://ollama.com)) works ArchitectTree models through
the server's MCP. Each case of the evaluation set (`evals/*.toml`, 60
requests in Japanese and English: structure, requirements, use cases,
states, actions, changes, questions and SysML text) gets a fresh private
project; the model is given the tools and a short SysML v2 guide, and the
model it leaves is checked with `read_model` and `validate_model`. Nothing
goes to the model but from this machine: Ollama stays on `127.0.0.1`, and
the agent reaches the server outward with your token.

```sh
ollama pull qwen3:30b                        # any model with tool calling
export ARCHITECTTREE_TOKEN=atp_...           # a personal access token, write scope
architecttree-link eval --model qwen3:30b    # the development stack at localhost:5173
architecttree-link eval --model qwen3:30b --repeat 3 --lang ja,en --out results/qwen3-30b
```

| Option | |
|---|---|
| `--model NAME` | The model, as `ollama list` names it |
| `--profile modeling\|full` | The tools offered: `modeling` (`list_projects`, `read_model`, `edit_model`, `import_sysml`, `validate_model`, the default) or all of them |
| `--lang ja,en` | The languages of the requests (default `ja`) |
| `--repeat N` | Runs each case N times, to see how much results vary (default 1) |
| `--only TEXT` | Only cases whose category or id contains TEXT (repeatable), such as `--only states` |
| `--server URL` | The ArchitectTree server (default `http://localhost:5173`, the development stack) |
| `--owner NAME` | The user or organization that owns the projects made (default: the token's user) |
| `--num-ctx N` | The context length (default 32768: Ollama's own default cuts the tool definitions without saying so) |
| `--temperature T` | The sampling temperature (default: the model's) |
| `--max-turns N` | The most model answers in one conversation (default 24) |
| `--cases DIR` | A folder of case files instead of the built-in cases |
| `--out DIR` | Where `report.md` and `report.json` go (default `eval-results/<run>-<model>`) |
| `--check-cases` | Checks the cases themselves, with no model: every start imports, every reference passes and no start passes on its own |

The report gives, by category, the pass rate, the tool calls the model got
wrong (unknown tools, arguments that do not fit), tool calls a case,
conversations cut short, seconds a case, tokens a second, and the memory
the model took; `report.json` keeps every conversation's tool calls. Each
run makes `cases × languages × rounds` projects named `<run>-<case>-<lang><round>`:
run it on the development stack (no quotas there), or on a server where
`--owner` is an organization made for it.

## The AI panel of the editor

Started with `--assist`, the agent answers the editor's **AI** tab with
the model on Ollama: the request, the project, the open diagram and the
selected elements go from the browser to the agent, which runs the same
conversation loop as `eval` (the guide, the tools of `--profile`) and
calls the server's MCP with your token. The answer streams into the tab
with each tool call, and can be stopped. Every write is one commit in your
name, shown in the editor at once and undone from the history. With
"work on a branch", the agent makes a branch first and, when the model
changed it, opens a change proposal.

```sh
export ARCHITECTTREE_TOKEN=atp_...           # a personal access token of the server, write scope
architecttree-link --assist --model qwen3:30b                                  # architecttree.com
architecttree-link --assist --model qwen3:30b --server http://localhost:5173   # the development stack
```

| Option | |
|---|---|
| `--assist` | Answer the AI tab (needs `--model` and `ARCHITECTTREE_TOKEN`) |
| `--model NAME` | The model, as `ollama list` names it |
| `--server URL` | The server the AI works on (default `https://architecttree.com`); only its pages may ask |
| `--ollama URL` | Ollama (default `http://127.0.0.1:11434`) |
| `--num-ctx N` | The context length (default 32768) |
| `--profile modeling\|full` | The tools offered (default `modeling`, as `eval` measures) |
| `--assist-log` | Keep the conversations in `~/architecttree-llm/logs/assist-YYYY-MM-DD.jsonl` (off by default; they never leave the machine) |

The same can go in the settings file: `assist = true`, `model = "..."`,
`ollama = "..."`, `assist-log = true`. The token stays in the agent; the
browser never sees it.

## Safety

- It listens on 127.0.0.1 only, never on the network.
- Only pages of `https://architecttree.com`, `https://staging.architecttree.com`
  and the development server `http://localhost:5173` may connect (checked by
  the browser's Origin and the Host header), and only after pairing with the
  code shown in your terminal. Tokens are kept hashed, per site, in
  `~/.config/architecttree-link/tokens.json`.
- Recordings are written to its folder of recordings only, under names it
  makes, and only the files in that folder (and one level down) are read.
- By default it only reads. Publishing, service calls and parameter changes
  need `--allow-write` (or `--write-topic`), and the editor shows when a
  connection may write. Services that only read (a managed node's
  `get_state`, reading parameters) are called without it, when the browser
  names their type.

## The protocol

`architecttree-link/1`: JSON messages over the WebSocket, described in
[`protocol.schema.json`](protocol.schema.json). In short: `hello` (with the
token) or `pair`; `graph` (the nodes with their publishers, subscribers,
services and clients, sent again when it changes); `types` (`.msg` texts from
the model); `subscribe` (thinned to `maxRate` per second, the latest kept;
images and point clouds as their size only unless asked); `publish`; `call`;
`param` (`get` / `set`); `record` / `record_stop`, `recordings` and `replay`
(the messages of a recording as samples, at the pace recorded or faster).

## Trying it with ROS 2 Jazzy in Docker

```sh
architecttree-link --domain 7 --allow-write &
docker run --rm -it --network host -e ROS_DOMAIN_ID=7 ros:jazzy \
  ros2 topic pub -r 2 /chatter std_msgs/msg/String "{data: hello}"
```

The editor then shows the node of `ros2 topic pub` publishing `/chatter`
(`std_msgs/msg/String`). `--network host` lets DDS discovery reach the agent
(on Linux; Docker Desktop on macOS and Windows does not pass multicast).
