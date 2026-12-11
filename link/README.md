# architecttree-link

Connects the [ArchitectTree](https://architecttree.com) editor in your browser
to the ROS 2 system running on your machine: the editor shows the running
nodes and topics against your SysML v2 model, live values, and (later) runs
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
| `--msg-dir DIR` | More `.msg` / `.srv` files (repeatable); the editor also sends the types of the model |
| `--port N` | Another port than 7447 |
| `--origin URL` | Another site that may connect (repeatable) |
| `architecttree-link tokens` | The paired browsers; `tokens revoke <id>` or `tokens revoke all` |

The same settings can go in `~/.config/architecttree-link/config.toml`
(`port`, `domain`, `allow-write`, `write-topics`, `msg-dirs`, `origins`).

## Safety

- It listens on 127.0.0.1 only, never on the network.
- Only pages of `https://architecttree.com`, `https://staging.architecttree.com`
  and the development server `http://localhost:5173` may connect (checked by
  the browser's Origin and the Host header), and only after pairing with the
  code shown in your terminal. Tokens are kept hashed, per site, in
  `~/.config/architecttree-link/tokens.json`.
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
`param` (`get` / `set`).

## Trying it with ROS 2 Jazzy in Docker

```sh
architecttree-link --domain 7 --allow-write &
docker run --rm -it --network host -e ROS_DOMAIN_ID=7 ros:jazzy \
  ros2 topic pub -r 2 /chatter std_msgs/msg/String "{data: hello}"
```

The editor then shows the node of `ros2 topic pub` publishing `/chatter`
(`std_msgs/msg/String`). `--network host` lets DDS discovery reach the agent
(on Linux; Docker Desktop on macOS and Windows does not pass multicast).
