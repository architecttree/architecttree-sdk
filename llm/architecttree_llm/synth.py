"""Synthetic models: parts of robots, appliances, cars and the like put
together from templates, with a description in Japanese and English of
what to build. Everything here is made from word lists by a seeded random
generator: no person's project and no other model's output goes in.
"""

from __future__ import annotations

import itertools
import random
from dataclasses import dataclass, field

# Each domain: the system's names, the parts it can have (with attributes
# and the port defs they use) and the port defs.
DOMAINS = {
    "robot": {
        "packages": ["MobileRobot", "ServiceRobot", "DeliveryRobot", "CleaningRobot"],
        "systems": ["Robot", "Rover", "Carrier"],
        "parts": {
            "Motor": (["maxTorque", "ratedSpeed"], ["Power", "Command"]),
            "Battery": (["capacity", "voltage"], ["Power"]),
            "Lidar": (["range", "scanRate"], ["Scan", "Power"]),
            "Camera": (["resolution", "frameRate"], ["Image", "Power"]),
            "Controller": (["cycleTime"], ["Command", "Scan", "Image"]),
            "Gripper": (["gripForce"], ["Command"]),
            "Imu": (["sampleRate"], ["Odometry"]),
            "Wheel": (["diameter"], []),
        },
        "ports": ["Power", "Command", "Scan", "Image", "Odometry"],
    },
    "appliance": {
        "packages": ["WashingMachine", "Refrigerator", "AirConditioner", "CoffeeMaker"],
        "systems": ["Appliance", "Machine", "Unit"],
        "parts": {
            "Pump": (["flowRate"], ["Water", "Power"]),
            "Heater": (["heatingPower"], ["Power", "Heat"]),
            "Compressor": (["coolingCapacity"], ["Power"]),
            "ControlBoard": (["firmwareVersion"], ["Signal", "Power"]),
            "Display": (["brightness"], ["Signal"]),
            "DoorSensor": (["threshold"], ["Signal"]),
            "Thermostat": (["setPoint"], ["Signal", "Heat"]),
            "PowerSupply": (["ratedPower"], ["Power"]),
        },
        "ports": ["Power", "Water", "Signal", "Heat"],
    },
    "car": {
        "packages": ["Vehicle", "ElectricCar", "Truck", "Bus"],
        "systems": ["Car", "Vehicle", "Chassis"],
        "parts": {
            "Engine": (["displacement", "maxPower"], ["Torque", "Fuel"]),
            "Transmission": (["gearCount"], ["Torque"]),
            "BrakeSystem": (["brakeForce"], ["CanBus"]),
            "Ecu": (["clockRate"], ["CanBus"]),
            "FuelTank": (["volume"], ["Fuel"]),
            "TractionBattery": (["capacity", "voltage"], ["Power", "CanBus"]),
            "InverterUnit": (["efficiency"], ["Power", "Torque"]),
            "Wheel": (["diameter"], ["Torque"]),
        },
        "ports": ["Torque", "Fuel", "CanBus", "Power"],
    },
    "drone": {
        "packages": ["Drone", "Quadcopter", "SurveyDrone"],
        "systems": ["Drone", "Copter", "Aircraft"],
        "parts": {
            "Propeller": (["diameter", "pitch"], ["Thrust"]),
            "Motor": (["kv", "maxCurrent"], ["Power", "Pwm", "Thrust"]),
            "Esc": (["maxCurrent"], ["Power", "Pwm"]),
            "FlightController": (["loopRate"], ["Pwm", "Telemetry"]),
            "Gps": (["accuracy"], ["Telemetry"]),
            "Battery": (["capacity", "cellCount"], ["Power"]),
            "Camera": (["resolution"], ["Telemetry"]),
        },
        "ports": ["Power", "Pwm", "Thrust", "Telemetry"],
    },
    "factory": {
        "packages": ["AssemblyLine", "PackingCell", "Warehouse"],
        "systems": ["Line", "Cell", "Station"],
        "parts": {
            "Conveyor": (["beltSpeed", "beltLength"], ["Material", "Command"]),
            "RobotArm": (["reach", "payload"], ["Material", "Command"]),
            "Plc": (["scanTime"], ["Command", "Signal"]),
            "Scanner": (["readRate"], ["Signal", "Material"]),
            "Scale": (["maxLoad"], ["Signal", "Material"]),
            "SafetyFence": (["height"], ["Signal"]),
        },
        "ports": ["Material", "Command", "Signal"],
    },
}

ATTRIBUTE_TYPES = ["Real", "Real", "Integer", "Real"]

REQUIREMENTS = {
    "MassLimit": ("総質量は {n} kg 以下であること。", "The total mass shall be at most {n} kg."),
    "SpeedLimit": ("最高速度は {n} km/h 以下であること。", "The top speed shall be at most {n} km/h."),
    "BatteryLife": ("連続して {n} 時間以上動くこと。", "It shall run for at least {n} hours."),
    "NoiseLimit": ("騒音は {n} dB 以下であること。", "The noise shall be at most {n} dB."),
    "StartupTime": ("{n} 秒以内に起動すること。", "It shall start within {n} seconds."),
}

STATE_SETS = [
    ("PowerStates", ["off", "standby", "running"]),
    ("ModeStates", ["idle", "working", "charging"]),
    ("DoorStates", ["closed", "opening", "opened"]),
    ("RunStates", ["stopped", "moving", "paused"]),
]

ACTION_SETS = [
    ("StartUp", ["selfTest", "calibrate", "ready"]),
    ("Shutdown", ["saveState", "powerDown"]),
    ("Inspect", ["capture", "analyze", "report"]),
    ("Refill", ["openLid", "fill", "closeLid"]),
]

USE_CASES = [
    ("Operate", "Operator"),
    ("Maintain", "Technician"),
    ("Monitor", "Supervisor"),
]

JA_LIST_SEP = "、"


def ja_list(items: list[str]) -> str:
    return JA_LIST_SEP.join(items)


def en_list(items: list[str]) -> str:
    if len(items) <= 1:
        return "".join(items)
    return ", ".join(items[:-1]) + " and " + items[-1]


def lower_first(name: str) -> str:
    return name[0].lower() + name[1:]


@dataclass
class Part:
    name: str
    attributes: list[tuple[str, str]]
    ports: list[str]


@dataclass
class Synthetic:
    """A synthetic model: its SysML v2 text and how to ask for it."""

    id: str
    sysml: str
    ja: str
    en: str
    names: list[str] = field(default_factory=list)


def make(rng: random.Random, number: int) -> Synthetic:
    """One synthetic model. The same rng state gives the same model."""
    domain_name = rng.choice(sorted(DOMAINS))
    domain = DOMAINS[domain_name]
    package = rng.choice(domain["packages"])
    system = rng.choice(domain["systems"])
    if system == package:
        system = system + "System"
    part_names = rng.sample(sorted(domain["parts"]), rng.randint(2, min(5, len(domain["parts"]))))
    parts: list[Part] = []
    for name in part_names:
        attributes, ports = domain["parts"][name]
        chosen = rng.sample(attributes, rng.randint(0, len(attributes)))
        parts.append(
            Part(
                name,
                [(a, rng.choice(ATTRIBUTE_TYPES)) for a in chosen],
                rng.sample(ports, rng.randint(0, len(ports))),
            )
        )
    port_defs = sorted({p for part in parts for p in part.ports})
    usages = []  # (usage name, part def, multiplicity)
    for part in parts:
        count = rng.choice([1, 1, 1, 2, 4]) if part.name in ("Wheel", "Motor", "Propeller") else 1
        usages.append((lower_first(part.name), part.name, count))
    # Connections between ports of the same port def on two different parts.
    connections = []
    for port in port_defs:
        owners = [(u, d) for (u, d, c) in usages if c == 1 and any(p.name == d and port in p.ports for p in parts)]
        if len(owners) >= 2 and rng.random() < 0.6:
            (a, _), (b, _) = rng.sample(owners, 2)
            connections.append((a, b, port))

    extras = rng.sample(["requirement", "states", "actions", "usecase", "none", "none"], rng.randint(0, 2))
    lines = [f"package {package} {{"]
    ja: list[str] = [f"パッケージ {package} を作ってください。"]
    en: list[str] = [f"Make a package {package}."]
    names = [package, system]
    if port_defs:
        lines += [f"    port def {p};" for p in port_defs]
        ja.append(f"port def {ja_list(port_defs)} を置きます。")
        en.append(f"It has the port defs {en_list(port_defs)}.")
        names += port_defs
    for part in parts:
        names.append(part.name)
        features = [f"attribute {a} : {t};" for a, t in part.attributes]
        features += [f"port {lower_first(p)} : {p};" for p in part.ports]
        if features:
            lines.append(f"    part def {part.name} {{")
            lines += [f"        {f}" for f in features]
            lines.append("    }")
        else:
            lines.append(f"    part def {part.name};")
        said_ja, said_en = [], []
        if part.attributes:
            said_ja.append("属性 " + ja_list([f"{a}（{t}）" for a, t in part.attributes]))
            said_en.append("the attributes " + en_list([f"{a} : {t}" for a, t in part.attributes]))
        if part.ports:
            said_ja.append("ポート " + ja_list([f"{lower_first(p)}（{p} 型）" for p in part.ports]))
            said_en.append("the ports " + en_list([f"{lower_first(p)} of type {p}" for p in part.ports]))
        if said_ja:
            ja.append(f"part def {part.name} には {'と'.join(said_ja)} を持たせます。")
            en.append(f"The part def {part.name} has {' and '.join(said_en)}.")
        else:
            ja.append(f"part def {part.name} を作ります。")
            en.append(f"Make a part def {part.name}.")
    lines.append(f"    part def {system} {{")
    for usage, definition, count in usages:
        lines.append(f"        part {usage} : {definition}" + (f"[{count}];" if count > 1 else ";"))
    for a, b, port in connections:
        lines.append(f"        connect {a}.{lower_first(port)} to {b}.{lower_first(port)};")
    lines.append("    }")
    ja.append(
        f"part def {system} は "
        + ja_list([f"{u}（{d} 型" + (f"、{c} 個）" if c > 1 else "）") for u, d, c in usages])
        + " を部品に持ちます。"
    )
    en.append(
        f"The part def {system} has the parts "
        + en_list([f"{u} of type {d}" + (f" [{c}]" if c > 1 else "") for u, d, c in usages])
        + "."
    )
    for a, b, port in connections:
        p = lower_first(port)
        ja.append(f"{system} の中で {a}.{p} を {b}.{p} につなぎます。")
        en.append(f"Inside {system}, connect {a}.{p} to {b}.{p}.")

    if "requirement" in extras:
        chosen = rng.sample(sorted(REQUIREMENTS), rng.randint(1, 2))
        for i, name in enumerate(chosen, start=1):
            text_ja, text_en = REQUIREMENTS[name]
            n = rng.choice([2, 3, 5, 8, 10, 12, 20, 30, 45, 60])
            lines.append(f"    requirement def <'R{i}'> {name} {{ doc /* {text_en.format(n=n)} */ }}")
            ja.append(f"要求の定義 {name}（reqId R{i}、本文「{text_ja.format(n=n)}」）を作ります。")
            en.append(f'Make a requirement def {name} with reqId R{i} and the text "{text_en.format(n=n)}".')
            names.append(name)
    if "states" in extras:
        name, states = rng.choice(STATE_SETS)
        lines.append(f"    state def {name} {{")
        lines += [f"        state {s};" for s in states]
        transitions = list(itertools.pairwise(states)) + [(states[-1], states[0])]
        lines += [f"        transition first {a} then {b};" for a, b in transitions]
        lines.append("    }")
        ja.append(
            f"state def {name} に状態 {ja_list(states)} と、遷移 "
            + ja_list([f"{a}→{b}" for a, b in transitions])
            + " を作ります。"
        )
        en.append(
            f"Make a state def {name} with the states {en_list(states)} and the transitions "
            + en_list([f"{a} to {b}" for a, b in transitions])
            + "."
        )
        names.append(name)
    if "actions" in extras:
        name, actions = rng.choice(ACTION_SETS)
        lines.append(f"    action def {name} {{")
        lines.append(f"        action {actions[0]};")
        lines += [f"        then action {a};" for a in actions[1:]]
        lines.append("    }")
        ja.append(f"action {ja_list(actions)} をこの順番で行う action def {name} を作ります。")
        en.append(f"Make an action def {name} that does the actions {en_list(actions)} in that order.")
        names.append(name)
    if "usecase" in extras:
        name, actor = rng.choice(USE_CASES)
        lines.append(f"    part def {actor};")
        lines.append(f"    use case def {name} {{")
        lines.append(f"        subject {lower_first(system)} : {system};")
        lines.append(f"        actor {lower_first(actor)} : {actor};")
        lines.append("    }")
        ja.append(
            f"part def {actor} と、主体（subject）が {system} 型の {lower_first(system)}、"
            f"アクターが {actor} 型の {lower_first(actor)} の use case def {name} を作ります。"
        )
        en.append(
            f"Make a part def {actor} and a use case def {name} whose subject is "
            f"{lower_first(system)} of type {system} and whose actor is {lower_first(actor)} of type {actor}."
        )
        names += [name, actor]
    lines.append("}")
    return Synthetic(
        id=f"synthetic-{number:05d}",
        sysml="\n".join(lines) + "\n",
        ja="".join(ja),
        en=" ".join(en),
        names=names,
    )


def make_many(count: int, seed: int) -> list[Synthetic]:
    rng = random.Random(seed)
    return [make(rng, i) for i in range(count)]
