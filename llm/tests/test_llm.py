"""python3 -m unittest discover -s tests (from sdk/llm)."""

from __future__ import annotations

import random
import re
import tempfile
import unittest
from pathlib import Path

from fake import DOCUMENT, FakeServer

from architecttree_llm import dataset, paraphrase, runner, sources, synth, tasks
from architecttree_llm.__main__ import main
from architecttree_llm.model import KEYWORDS, Model

SDK = Path(__file__).resolve().parents[2]


def shop() -> Model:
    return Model.from_json(DOCUMENT)


def source() -> runner.Source:
    return runner.Source(id="sample-shop", origin="sample", document=DOCUMENT)


class Synthetic(unittest.TestCase):
    def test_the_same_seed_gives_the_same_models(self):
        a = [s.sysml for s in synth.make_many(20, 7)]
        b = [s.sysml for s in synth.make_many(20, 7)]
        self.assertEqual(a, b)
        self.assertNotEqual(a, [s.sysml for s in synth.make_many(20, 8)])

    def test_models_are_well_formed_and_use_no_keyword_as_a_name(self):
        for s in synth.make_many(300, 3):
            self.assertEqual(s.sysml.count("{"), s.sysml.count("}"), s.sysml)
            declared = re.findall(
                r"\b(?:part|port|state|action|attribute|actor|subject)\s+(?:def\s+)?([A-Za-z_]\w*)", s.sysml
            )
            for name in declared:
                self.assertNotIn(name, KEYWORDS, s.sysml)
            for name in s.names:
                self.assertIn(name, s.sysml)
                self.assertIn(name, s.en)
                self.assertIn(name, s.ja)
            self.assertTrue(s.sysml.startswith(f"package {s.names[0]} {{"))


class Models(unittest.TestCase):
    def test_qualified_names_and_types(self):
        m = shop()
        battery = m.elements["rb"]
        self.assertEqual(m.qualified(battery), "Shop::Robot::battery")
        self.assertEqual(m.typing(battery)[1]["name"], "Battery")
        self.assertEqual(m.find("Shop::Battery::outlet")["id"], "bo")
        self.assertFalse(m.referenced(battery, besides={"t2"}))
        self.assertTrue(m.referenced(m.elements["b"]))

    def test_library_elements_and_keyword_names_are_not_used(self):
        m = Model.from_json(
            {
                "elements": [
                    {"id": "l", "name": "Lib", "owner": None, "type": "Package", "library": {"project": "x"}},
                    {"id": "k", "name": "item", "owner": None, "type": "Package"},
                    {"id": "q", "name": "a b", "owner": None, "type": "Package"},
                ],
                "relationships": [],
            }
        )
        for id in "lkq":
            self.assertIsNone(m.qualified(m.elements[id]))


class Tasks(unittest.TestCase):
    def test_adding_a_part_back(self):
        task = tasks.add_feature(shop(), shop().elements["rb"])
        self.assertEqual(task.kind, "add-part")
        self.assertEqual(task.setup, [{"op": "delete", "kind": "element", "id": "Shop::Robot::battery"}])
        self.assertEqual(task.en, "Add a part battery of type Battery with multiplicity 2 to Robot.")
        self.assertEqual(task.ja, "Robot に Battery 型の part battery を足してください（多重度 2）。")
        name, arguments = task.calls[1]
        self.assertEqual(name, "edit_model")
        self.assertEqual(
            arguments["ops"],
            [
                {
                    "op": "create",
                    "kind": "element",
                    "id": "new",
                    "data": {
                        "type": "PartUsage",
                        "name": "battery",
                        "owner": "Shop::Robot",
                        "properties": {"multiplicity": "2"},
                    },
                },
                {
                    "op": "create",
                    "kind": "relationship",
                    "id": "t1",
                    "data": {"type": "FeatureTyping", "source": "new", "target": "Shop::Battery"},
                },
            ],
        )
        self.assertEqual([c[0] for c in task.calls], ["read_model", "edit_model", "validate_model"])
        self.assertEqual(task.present, ["Shop::Robot::battery"])

    def test_adding_an_attribute_keeps_its_type(self):
        task = tasks.add_feature(shop(), shop().elements["bc"])
        op = task.calls[1][1]["ops"][0]
        self.assertEqual(op["data"]["properties"], {"attributeType": "Real"})
        self.assertIn("Real 型の属性 capacity", task.ja)

    def test_a_question_does_not_change_the_model(self):
        task = tasks.question_parts(shop(), shop().elements["r"])
        self.assertTrue(task.unchanged)
        self.assertEqual(task.calls, [("read_model", {"format": "sysml"})])
        self.assertEqual(task.answer_en, "Robot has 1 part: battery : Battery.")

    def test_derive_mixes_kinds_and_is_repeatable(self):
        a = tasks.derive(shop(), random.Random(1), 6)
        b = tasks.derive(shop(), random.Random(1), 6)
        self.assertEqual([t.key for t in a], [t.key for t in b])
        self.assertEqual(len(a), 6)
        self.assertGreaterEqual(len({t.kind for t in a}), 5)


class Runner(unittest.TestCase):
    def tools(self, server):
        return runner.modeling_tools(server.tools())

    def test_a_task_becomes_one_example_a_language(self):
        server = FakeServer()
        task = tasks.add_feature(shop(), shop().elements["rb"])
        outcome = runner.run(server, source(), task, "llm-1", "GUIDE", self.tools(server), ["ja", "en"])
        self.assertIsNone(outcome.rejected)
        self.assertEqual([e["meta"]["lang"] for e in outcome.examples], ["ja", "en"])
        messages = outcome.examples[1]["messages"]
        self.assertEqual(messages[0]["content"], runner.system_message("GUIDE", "me/llm-1"))
        self.assertEqual(messages[1], {"role": "user", "content": task.en})
        self.assertEqual([m["role"] for m in messages[2:]], ["assistant", "tool"] * 3 + ["assistant"])
        call = messages[4]["tool_calls"][0]
        self.assertEqual(call["function"]["name"], "edit_model")
        self.assertEqual(call["function"]["arguments"]["project"], "me/llm-1")
        self.assertEqual(messages[5]["tool_call_id"], call["id"])
        self.assertEqual(messages[-1]["content"], task.answer_en)
        # The setup is not part of the conversation; the real results are.
        self.assertIn('"version": 3', messages[5]["content"])

    def test_only_the_modeling_tools_are_offered(self):
        tools = self.tools(FakeServer())
        self.assertEqual([t["function"]["name"] for t in tools], runner.MODELING_TOOLS)
        self.assertEqual(tools[0]["type"], "function")
        self.assertIn("parameters", tools[0]["function"])

    def test_validation_errors_reject_the_task(self):
        task = tasks.add_feature(shop(), shop().elements["rb"])
        outcome = runner.run(FakeServer(errors=2), source(), task, "x", "G", [], ["en"])
        self.assertEqual(outcome.examples, [])
        self.assertIn("validate_model", outcome.rejected)

    def test_a_failed_call_rejects_the_task(self):
        task = tasks.rename(shop(), shop().elements["b"], random.Random(1))
        outcome = runner.run(FakeServer(fail={"edit_model"}), source(), task, "x", "G", [], ["en"])
        self.assertIn("edit_model failed", outcome.rejected)

    def test_a_model_that_does_not_end_as_asked_rejects_the_task(self):
        task = tasks.rename(shop(), shop().elements["b"], random.Random(1))
        task.present = ["Shop::Nothing"]
        outcome = runner.run(FakeServer(), source(), task, "x", "G", [], ["en"])
        self.assertEqual(outcome.rejected, "Shop::Nothing is missing")

    def test_long_results_are_cut_as_the_conversation_cuts_them(self):
        self.assertEqual(runner.cut("short"), "short")
        long = runner.cut("x" * 30_000)
        self.assertTrue(long.startswith("x" * runner.MAX_RESULT_CHARS))
        self.assertTrue(long.endswith(runner.CUT_NOTE))

    def test_the_same_as_the_agents_loop(self):
        """The system message, the cut and the tools match sdk/link's loop."""
        conversation = (SDK / "link/src/assist/conversation.rs").read_text()
        self.assertIn(
            'The project to work on is {p}: pass \\"{p}\\" as the project argument of the tools.', conversation
        )
        self.assertIn(f"MAX_RESULT_CHARS: usize = {runner.MAX_RESULT_CHARS:_}".replace("_", "_"), conversation)
        self.assertIn(runner.CUT_NOTE.strip("\n"), conversation)
        tools_rs = (SDK / "link/src/assist/tools.rs").read_text()
        listed = re.search(r"MODELING_TOOLS: &\[&str\] = &\[(.*?)\];", tools_rs, re.DOTALL).group(1)
        self.assertEqual(re.findall(r'"(\w+)"', listed), runner.MODELING_TOOLS)


class Dataset(unittest.TestCase):
    def example(self, request, names=(), source="s1"):
        return {
            "messages": [
                {"role": "system", "content": "G"},
                {"role": "user", "content": request},
                {"role": "assistant", "content": "ok"},
            ],
            "tools": [],
            "meta": {"source": source, "names": list(names)},
        }

    def test_the_eval_set_is_read(self):
        cases = dataset.load_evals()
        self.assertGreaterEqual(len(cases), 60)
        motor = next(c for c in cases if c.id == "st-motor")
        self.assertIn("motor", motor.names)

    def test_examples_like_the_eval_cases_are_dropped(self):
        cases = dataset.load_evals()
        same = self.example("In the Robot package, add a part def Motor, and give Robot a part motor of type Motor.")
        self.assertEqual(dataset.too_close(same, cases), "st-motor")
        close = self.example("Robot に Motor を", names=["Robot", "Motor", "motor"])
        self.assertIsNotNone(dataset.too_close(close, cases))
        far = self.example("Add a part def Gearbox.", names=["Factory", "Gearbox", "Conveyor", "beltSpeed"])
        self.assertIsNone(dataset.too_close(far, cases))

    def test_split_keeps_a_source_in_one_split_and_drops_repeats(self):
        examples = [self.example(f"Add a part def Gearbox{i}.", source=f"s{i % 40}") for i in range(400)]
        examples.append(self.example("Add a part def Gearbox0.", source="s0"))
        splits, dropped = dataset.split(examples, [], 0.1, 0.1)
        self.assertEqual(dropped, {"eval": 0, "repeat": 1})
        self.assertEqual(sum(len(v) for v in splits.values()), 400)
        self.assertTrue(splits["valid"] and splits["test"])
        for rows in splits.values():
            for row in rows:
                self.assertEqual(set(row), {"messages", "tools"})

    def test_the_same_question_of_two_models_is_not_a_repeat(self):
        a = self.example("Which parts does Robot have?")
        b = self.example("Which parts does Robot have?")
        b["messages"][-1]["content"] = "other"
        self.assertNotEqual(dataset.fingerprint(a), dataset.fingerprint(b))
        self.assertEqual(dataset.fingerprint(a), dataset.fingerprint(self.example("Which parts does Robot have?")))

    def test_tool_call_arguments_as_text(self):
        example = {
            "messages": [
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{"id": "c", "type": "function", "function": {"name": "f", "arguments": {"a": 1}}}],
                }
            ],
            "tools": [],
        }
        self.assertEqual(
            dataset.for_training(example, "string")["messages"][0]["tool_calls"][0]["function"]["arguments"], '{"a": 1}'
        )
        self.assertEqual(
            dataset.for_training(example)["messages"][0]["tool_calls"][0]["function"]["arguments"], {"a": 1}
        )


class Paraphrase(unittest.TestCase):
    def test_only_models_whose_license_allows_it(self):
        self.assertTrue(paraphrase.allowed("qwen3:30b"))
        self.assertTrue(paraphrase.allowed("gpt-oss:120b"))
        self.assertFalse(paraphrase.allowed("llama3.3:70b"))
        self.assertFalse(paraphrase.allowed("claude"))

    def test_a_rewording_must_keep_names_and_numbers(self):
        original = "Robot に Battery 型の part battery を足してください（多重度 2）。"
        self.assertTrue(paraphrase.kept(original, "Battery 型の part battery を、多重度 2 で Robot に追加して。"))
        self.assertFalse(paraphrase.kept(original, "Battery 型の part を、多重度 2 で Robot に追加して。"))
        self.assertFalse(paraphrase.kept(original, "Battery 型の part battery を Robot に追加して。"))
        self.assertFalse(paraphrase.kept(original, original))

    def test_the_reworded_example_keeps_the_calls(self):
        example = {"messages": [{"role": "user", "content": "a"}, {"role": "assistant", "content": "b"}], "meta": {}}
        out = paraphrase.reworded_example(example, "c", 1)
        self.assertEqual(out["messages"][0]["content"], "c")
        self.assertEqual(example["messages"][0]["content"], "a")
        self.assertEqual(out["meta"]["paraphrase"], 1)

    def test_the_command_refuses_other_models(self):
        with tempfile.TemporaryDirectory() as data:
            self.assertEqual(main(["--data", data, "paraphrase", "--model", "llama3.3:70b"]), 2)


class Sources(unittest.TestCase):
    def test_samples_from_the_repository(self):
        repo = sources.repository_root(Path(__file__).resolve())
        if not repo:
            self.skipTest("not in the ArchitectTree repository")
        found = sources.samples(repo)
        self.assertEqual(found[0].id, "sample-playground")
        self.assertTrue(any(s.id == "sample-tutorial-connect-parts" for s in found))
        for s in found:
            self.assertEqual(s.document["format"], "architecttree")

    def test_saved_sources_load_again(self):
        with tempfile.TemporaryDirectory() as data:
            saved = sources.synthetic(3, 1)
            sources.save(Path(data), saved)
            self.assertEqual([s.id for s in sources.load_all(Path(data))], [s.id for s in saved])

    def test_only_owner_slug(self):
        with self.assertRaises(ValueError):
            sources.project(None, "../../etc")


if __name__ == "__main__":
    unittest.main()
